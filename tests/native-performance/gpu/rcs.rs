//! Check the driver's packet encoding, addresses and retirement policy.
//! No claims about execution, forcewake or ordering on physical silicon.
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    NoFence,
    NoContextSave,
    MisleadingIdleEvent,
    InvalidMode,
    ShortStore,
    StrayStore,
    NoResetAck,
    WrongSource,
    NoMessage,
    StaleFence,
    StaleContext,
    StaleOutput,
}

struct Render {
    hardware: Hardware,
    fault: Fault,
    port: Vec<u32>,
    resets: usize,
}

impl Render {
    fn setup(fault: Fault) -> (Self, blt::Engine, topology::Topology) {
        let mut hardware = reset();
        let bcs = blt::Engine::after_gt_retirement(&mut hardware, 8192, 0).unwrap();
        hardware.write(0x9120, (1 << 25) | (8 << 20));
        let topology = topology::Topology::read(
            &hardware,
            topology::Platform::Gen9(nanami_uapi::intel_graphics::Generation::CoffeeLake),
        )
        .unwrap();
        (
            Self {
                hardware,
                fault,
                port: Vec::new(),
                resets: 0,
            },
            bcs,
            topology,
        )
    }

    fn execute(&self, model: &mut Model) {
        let id = (self.port.len() / 4) as u32;
        let descriptor = self.port.last_chunk::<4>().unwrap();
        assert_eq!(&descriptor[..3], &[0, 0, id]);
        assert_eq!(descriptor[3] & 4095, 0x119);
        assert_eq!(descriptor[3], self.port[3]);
        let base = (descriptor[3] as usize) & !4095;
        let words = |addr, count| unsafe { std::slice::from_raw_parts(addr as *const u32, count) };
        let context = words(model.ggtt(base + PAGE), PAGE / 4);
        assert_eq!(context[2], 0x2244);
        let msi = model.regs.get(&0x44200) == Some(&(1 << 31));
        assert_eq!(context[7], if msi { 48 } else { 40 });
        assert_eq!(context[9] as usize, base + 22 * PAGE);
        assert_eq!(&context[0x1c..0x1e], &[0x21c8, 0x980]);
        assert_eq!(&context[0x41..0x44], &[0x11000001, 0x20c8, 0]);
        assert_eq!(&context[0x54..0x56], &[0x209c, 1 << 24]);
        assert_eq!(context[0xaa], 0x05000000);
        let root = (context[0x31] as usize) << 32 | context[0x33] as usize;
        let status = model.regs[&0x2080] as usize;
        assert_eq!(status, base + 23 * PAGE);
        let ring = words(model.ggtt(context[9] as usize), context[7] as usize / 4);
        if msi {
            assert_eq!(model.regs[&0x4430c], 1);
            assert_eq!(model.regs[&0x44304], !1);
            assert_eq!(model.regs[&0x20a8], !1);
            assert_eq!(&ring[10..], &[0x01000000, 0]);
            model.regs.insert(
                0x44308,
                if self.fault == Fault::WrongSource {
                    1 << 16
                } else {
                    1
                },
            );
        }
        let batch = (ring[2] as usize) | ((ring[3] as usize) << 32);
        assert_eq!(&ring[..2], &[0x04000001, 0x18800101]);
        assert_eq!(batch >> 47, 0x1ffff);
        assert_eq!(batch & (PAGE - 1), (id as usize - 1) * 64);
        assert_eq!(
            &ring[4..10],
            &[0x7a000004, 0x01104020, (status + 512) as u32, 0, id, 0]
        );
        // Walk each page table independently. The ring, context and
        // completion storage must be inaccessible via this batch's VM.
        for address in (base..base + 24 * PAGE).step_by(PAGE) {
            let mut physical = root;
            for shift in [39, 30, 21, 12] {
                let entry = unsafe {
                    (model.local(physical) as *const u64)
                        .add((address >> shift) & 511)
                        .read()
                };
                if entry & 1 == 0 {
                    break;
                }
                assert_ne!(shift, 12, "private control storage leaked into PPGTT");
                physical = entry as usize & !4095;
            }
        }
        let batch_page = batch & !(PAGE - 1);
        let expected_dest = batch_page + PAGE;
        for gpu in [batch_page, expected_dest] {
            let local = model.ppgtt(root, gpu);
            for &pte in model.ggtt.iter().filter(|p| *p & 1 != 0) {
                let physical = pte as usize & !4095;
                if let Some(memory) = model
                    .memory
                    .iter()
                    .find(|b| physical >= b.physical && physical < b.physical + b.bytes)
                {
                    assert_ne!(
                        memory.local + physical - memory.physical,
                        local,
                        "GGTT alias"
                    );
                }
            }
        }
        let packet = words(model.ppgtt(root, batch), 10);
        for (n, offset) in [0, PAGE - 4].into_iter().enumerate() {
            let store = &packet[4 * n..][..4];
            assert_eq!(
                &store[..3],
                &[
                    0x10000002,
                    (expected_dest + offset) as u32,
                    ((expected_dest >> 32) & 0xffff) as u32
                ]
            );
            assert_ne!(store[3], 0);
            if id == 7 && self.fault == Fault::StaleOutput {
                continue;
            }
            if n == 1 && self.fault == Fault::ShortStore {
                continue;
            }
            let addr = model.ppgtt(root, store[1] as usize | (store[2] as usize) << 32);
            unsafe { (addr as *mut u32).write(store[3]) };
        }
        assert_ne!(packet[3], packet[7]);
        assert_eq!(packet[8], 0x05000000);
        if self.fault == Fault::StrayStore {
            unsafe { (model.ppgtt(root, expected_dest + 8) as *mut u32).write(1) };
        }
        if self.fault != Fault::NoFence {
            let fence = model.ggtt(ring[6] as usize) as *mut u32;
            assert_eq!(unsafe { fence.read() }, 0);
            let value = if id == 7 && self.fault == Fault::StaleFence {
                1
            } else {
                ring[8]
            };
            unsafe { fence.write(value) };
        }
        model.regs.insert(
            0x209c,
            if self.fault == Fault::InvalidMode {
                u32::MAX
            } else {
                1 << 9
            },
        );
        if !matches!(self.fault, Fault::NoContextSave | Fault::NoResetAck) {
            let status = if self.fault == Fault::MisleadingIdleEvent {
                0x11
            } else {
                0x18
            };
            let slot = (id - 1) % 6;
            let entry = 0x2370 + slot as usize * 8;
            let saved = if id == 7 && self.fault == Fault::StaleContext {
                1
            } else {
                id
            };
            model.regs.insert(entry, status);
            model.regs.insert(entry + 4, saved);
            model.regs.insert(0x23a0, slot);
        }
    }
}

impl Registers for Render {
    fn read(&self, offset: Word) -> u32 {
        self.hardware.read(offset)
    }
    fn write(&mut self, offset: Word, value: u32) {
        let mut model = self.hardware.0.borrow_mut();
        match offset {
            0x2230 => {
                self.port.push(value);
                if self.port.len() % 4 == 0 {
                    self.execute(&mut model);
                }
            }
            0x20d0 => {
                let ready = value & 1 != 0 && self.fault != Fault::NoResetAck;
                model.regs.insert(offset, if ready { 3 } else { 0 });
            }
            0x941c => {
                assert_eq!(value, 2);
                assert_eq!(model.regs[&0x20d0], 3);
                self.resets += 1;
            }
            0x44308 => {
                assert_eq!(model.regs[&0x44200], 0);
                assert_eq!(value, 1);
                *model.regs.get_mut(&offset).unwrap() &= !value;
            }
            0x44200 | 0x44304 | 0x4430c | 0x2000..=0x2fff => {
                model.regs.insert(offset, value);
            }
            gen9::GGTT_FLUSH_CONTROL => {
                model.regs.insert(offset, value);
            }
            _ => panic!("unexpected write outside RCS: {offset:#x}"),
        }
    }
    fn pte(&self, index: Word) -> u64 {
        self.hardware.pte(index)
    }
    fn write_pte(&mut self, index: Word, value: u64) {
        self.hardware.write_pte(index, value);
    }
}

#[test]
fn private_batch_has_its_own_logical_context_and_two_mapped_pages() {
    let (mut hw, owner, topology) = Render::setup(Fault::None);
    let prior = hw.hardware.0.borrow().ggtt[..7].to_vec();
    assert_eq!(
        rcs::probe(&mut hw, 8192, 0, &topology, &owner, rcs::Probe::Poll),
        Ok(())
    );
    assert_eq!(hw.port.len(), 7 * 4);
    assert_eq!(hw.resets, 0);
    assert_eq!(hw.hardware.0.borrow().ggtt[..7], prior);
}

#[test]
fn incomplete_fences_or_saves_only_request_render_reset_and_keep_dma_pinned() {
    for fault in [
        Fault::NoFence,
        Fault::NoContextSave,
        Fault::MisleadingIdleEvent,
        Fault::InvalidMode,
        Fault::NoResetAck,
    ] {
        let (mut hw, owner, topology) = Render::setup(fault);
        let base = gen9::free_span(&hw, 8192, 24).unwrap();
        assert_eq!(
            rcs::probe(&mut hw, 8192, 0, &topology, &owner, rcs::Probe::Poll),
            Err(RequestError::Transport)
        );
        assert_eq!(hw.resets, if fault == Fault::NoResetAck { 0 } else { 2 });
        assert_eq!(hw.read(0x20d0), 0);
        for page in base..base + 24 {
            assert_ne!(hw.pte(page) & 1, 0);
        }
    }
}

#[test]
fn wrapped_rcs_slots_cannot_replay_a_context_fence_or_store() {
    for fault in [Fault::StaleContext, Fault::StaleFence, Fault::StaleOutput] {
        let (mut hw, owner, topology) = Render::setup(fault);
        let retired = fault == Fault::StaleOutput;
        let expected = if retired {
            RequestError::Protocol
        } else {
            RequestError::Transport
        };
        assert_eq!(
            rcs::probe(&mut hw, 8192, 0, &topology, &owner, rcs::Probe::Poll),
            Err(expected)
        );
        assert_eq!(hw.port.len(), 7 * 4);
        assert_eq!(hw.resets, if retired { 0 } else { 2 });
    }
}

#[test]
fn rcs_completion_does_not_override_bad_output_or_damaged_canaries() {
    for fault in [Fault::ShortStore, Fault::StrayStore] {
        let (mut hw, owner, topology) = Render::setup(fault);
        assert_eq!(
            rcs::probe(&mut hw, 8192, 0, &topology, &owner, rcs::Probe::Poll),
            Err(RequestError::Protocol)
        );
        assert_eq!(hw.resets, 0);
    }
}

#[test]
fn probe_requires_ownership_forcewake_and_an_idle_single_slice_gt() {
    for (register, value) in [
        (0x203c, 1),
        (0x20d0, 4),
        (0x941c, 8),
        (0xd84, 0),
        (0x130044, u32::MAX),
    ] {
        let (mut hw, owner, topology) = Render::setup(Fault::None);
        hw.hardware.0.borrow_mut().regs.insert(register, value);
        assert!(rcs::probe(&mut hw, 8192, 0, &topology, &owner, rcs::Probe::Poll).is_err());
        assert!(hw.port.is_empty());
        assert_eq!(hw.resets, 0);
    }
    let (mut hw, owner, topology) = Render::setup(Fault::None);
    hw.hardware.write(0x9120, (3 << 25) | (8 << 20));
    let dual = topology::Topology::read(
        &hw.hardware,
        topology::Platform::Gen9(nanami_uapi::intel_graphics::Generation::CoffeeLake),
    )
    .unwrap();
    assert!(rcs::probe(&mut hw, 8192, 0, &dual, &owner, rcs::Probe::Poll).is_err());
    let mut hw = reset();
    let owner = blt::Engine::new(&mut hw, 8192, 0).unwrap();
    assert_eq!(
        rcs::probe(&mut hw, 8192, 0, &topology, &owner, rcs::Probe::Poll),
        Err(RequestError::Unsupported)
    );
}

struct Delivery {
    fault: Fault,
    actions: Vec<&'static str>,
}
impl rcs::Message for Delivery {
    fn enable(&mut self) -> Result<(), RequestError> {
        self.actions.push("enable");
        Ok(())
    }
    fn wait(&mut self, _: Word) -> Result<(), RequestError> {
        self.actions.push("wait");
        if self.fault == Fault::NoMessage {
            Err(RequestError::Transport)
        } else {
            Ok(())
        }
    }
    fn disable(&mut self) -> Result<(), RequestError> {
        self.actions.push("disable");
        Ok(())
    }
}

#[test]
fn rcs_msi_needs_delivery_and_source_and_retirement() {
    for (fault, expected) in [
        (Fault::None, Ok(())),
        (Fault::NoMessage, Err(RequestError::Transport)),
        (Fault::WrongSource, Err(RequestError::Protocol)),
        (Fault::NoFence, Err(RequestError::Transport)),
        (Fault::StaleFence, Err(RequestError::Transport)),
        (Fault::StaleOutput, Err(RequestError::Protocol)),
    ] {
        let (mut hw, owner, topology) = Render::setup(fault);
        let mut delivery = Delivery {
            fault,
            actions: Vec::new(),
        };
        hw.hardware.write(0x44304, 0xaa55_55aa);
        let mode = rcs::Probe::Interrupt(&mut delivery);
        assert_eq!(
            rcs::probe(&mut hw, 8192, 0, &topology, &owner, mode),
            expected
        );
        let posts = if matches!(fault, Fault::None | Fault::StaleFence | Fault::StaleOutput) {
            7
        } else {
            1
        };
        let mut actions = vec!["enable"];
        actions.extend(vec!["wait"; posts]);
        actions.push("disable");
        assert_eq!(delivery.actions, actions);
        assert_eq!(hw.read(0x44200), 0);
        assert_eq!(hw.read(0x44304), 0xaa55_55aa);
        assert_eq!(hw.read(0x4430c), 0);
        assert_eq!(
            hw.read(0x44308),
            if fault == Fault::WrongSource {
                1 << 16
            } else {
                0
            }
        );
        assert_eq!(hw.read(0x20a8), u32::MAX);
        assert_eq!(
            hw.resets,
            if matches!(fault, Fault::NoFence | Fault::StaleFence) {
                2
            } else {
                0
            }
        );
    }
}

#[test]
fn existing_interrupts_prevent_route_installation_and_submission() {
    for (register, value) in [(0x44200, 1 << 31), (0x44308, 1), (0x4430c, 1 << 16)] {
        let (mut hw, owner, topology) = Render::setup(Fault::None);
        hw.hardware.write(register, value);
        let mut delivery = Delivery {
            fault: Fault::None,
            actions: Vec::new(),
        };
        let mode = rcs::Probe::Interrupt(&mut delivery);
        assert_eq!(
            rcs::probe(&mut hw, 8192, 0, &topology, &owner, mode),
            Err(RequestError::Unsupported)
        );
        assert_eq!(hw.read(register), value);
        assert!(delivery.actions.is_empty());
        assert!(hw.port.is_empty());
    }
}
