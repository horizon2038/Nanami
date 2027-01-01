//! Check the driver's packet encoding, addresses and retirement policy.
//! No claims about execution, forcewake or ordering on physical silicon.
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    NoFence,
    LongShader,
    NoContextSave,
    InvalidCompletion,
    SetupReadback(Word, u32),
    LostMapping,
    WrongSwitch(u32),
    MisleadingIdleEvent,
    InvalidMode,
    ShortStore,
    StrayStore,
    LostCpuWrite,
    NoResetAck,
    StopTimeout,
    StopRejected,
    WrongSource,
    NoMessage,
    NoMsi,
    SetupError,
    StaleFence,
    StaleContext,
    StaleOutput,
    CachePolicy,
    L3Policy,
    BatchAccess,
    StaleAccess,
    Runtime(Incident),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Incident {
    PrivateFault, Msi, WrongOwner, Sticky, OtherEngine, Global, MissingWake, BusyIrq, StopRejected,
    Moving, MovingOnAck, NoAck, StuckRing, FaultStuck, BadHwsp, BadReadback,
}

struct Render {
    hardware: Hardware,
    broadwell: bool,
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
            0,
        )
        .unwrap();
        (
            Self {
                hardware,
                broadwell: false,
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
        assert_eq!(descriptor[3] & 4095, if self.broadwell { 0x13d } else { 0x11d });
        if let Fault::Runtime(incident) = self.fault {
            if id == 8 {
                // One failed client after the trusted seven submissions.
                assert_ne!(descriptor[3], self.port[3]);
                assert_eq!((model.regs[&0x23a0] >> 8) & 7, 1);
                model.regs.extend([
                    (0x2034, 0x40), (0x2030, 0x78), (0x203c, 1), (0x209c, 0),
                    (0x206c, 0xffdf_ffff), (0x23a0, 2), (0x2234, 0x24029),
                    (0x2238, if incident == Incident::WrongOwner { id - 1 } else { id }),
                    (0x4094, if incident == Incident::OtherEngine { 0x10d1 } else { 0xd1 }),
                ]);
                match incident {
                    Incident::Global => { model.regs.insert(0x4b14, 16); }
                    Incident::MissingWake => { model.regs.insert(0xd84, 0); }
                    Incident::BusyIrq => { model.regs.insert(0x44308, 4); }
                    _ => {}
                }
                return;
            }
        }
        // After resetting the queue the probe must use its own previous
        // image and the new CSB cursor. Never replay the failed ID.
        let job = if id > 8 { id - 8 } else { id };
        assert_eq!(descriptor[3], self.port[3]);
        let base = (descriptor[3] as usize) & !4095;
        let words = |addr, count| unsafe { std::slice::from_raw_parts(addr as *const u32, count) };
        let context = words(model.ggtt(base + PAGE), PAGE / 4);
        assert_eq!(context[2], 0x2244);
        let msi = model.regs.get(&0x44200) == Some(&(1 << 31));
        assert_eq!(context[3], if id == 1 { 0xf0009 } else { 0xf0008 });
        assert_eq!(context[5], 0);
        assert_eq!(context[7] % 8, 0);
        let saved = model.ggtt(base + 2 * PAGE) as *mut u32;
        // Model a hardware context write outside the register page.
        assert_eq!(unsafe { saved.read() }, if id == 9 { 7 } else { id - 1 });
        unsafe { saved.write(id) };
        let pages = if self.broadwell { 20 } else { 22 };
        let wa = base + (pages + 2) * PAGE;
        assert_eq!(context[0x1b] as usize, wa | if self.broadwell { 2 } else { 3 });
        let indirect = words(model.ggtt(wa), 48);
        assert_eq!(&indirect[..5], &[0x04000000, 0x12400002, 0xb118,
                   (wa + PAGE - 64) as u32, 0]);
        assert_eq!(&indirect[5..9], &[0, 0x11000001, 0xb118, 0x40600000]);
        assert_eq!(&indirect[9..15], &[0x7a000004, 0x100020, 0, 0, 0, 0]);
        assert_eq!(indirect[15], 0x14c00002);
        assert_eq!(&indirect[16..19], &indirect[2..5]);
        assert_eq!(&indirect[19..25], &[0x7a000004, 0x08304000, 0xd0, 0, 0, 0]);
        if self.broadwell {
            assert_eq!(indirect[25], 0x04000001);
            assert!(indirect[26..].iter().all(|&dw| dw == 0));
        } else {
            assert_eq!(&indirect[25..34], &[0, 0x11000005, 0x7014, 0x10000000,
                   0x2088, 0x20002, 0x2090, 0x10001000, 0x04000001]);
            assert!(indirect[34..].iter().all(|&dw| dw == 0));
        }
        assert_eq!(context[9] as usize, base + pages * PAGE);
        if self.broadwell {
            assert_eq!(&context[0x1c..0x1e], &[0x21c8, 0x5c0]);
            assert_eq!(&context[0x41..0x45], &[0x11000001, 0x20c8, 0, 0x05000000]);
            assert_eq!(context[0x51], 0);
            assert_eq!(model.regs[&0xb100], (15 << 19) | (1 << 14));
            assert_eq!(model.regs[&0x9424], 1);
            assert!(!model.regs.contains_key(&0xc800));
            assert!(!model.regs.contains_key(&0xb020));
        } else {
        assert_eq!(&context[0x1c..0x1e], &[0x21c8, 0x980]);
        let power = match (model.regs[&0x9120] >> 25).count_ones() {
            1 => 0x8000_0088,
            2 => 0x8005_0088,
            3 => 0x8005_8088,
            _ => unreachable!(),
        };
        assert_eq!(&context[0x41..0x44], &[0x11000001, 0x20c8, power]);
        for index in 0..64 {
            let expected = match index { 0 => 9, 2 => 0x3b, 63 => 0x37, _ => 0x30 };
            assert_eq!(model.regs[&(0xc800 + index * 4)], expected);
            let l3 = model.regs[&(0xb020 + index / 2 * 4)] >> (16 * (index % 2));
            assert_eq!(l3 & 0xffff, if index == 0 || index == 63 { 0x10 } else { 0x30 });
        }
        assert_eq!(&context[0x54..0x56], &[0x209c, 1 << 24]);
        assert_eq!(context[0xaa], 0x05000000);
        }
        let root = (context[0x31] as usize) << 32 | context[0x33] as usize;
        let status = model.regs[&0x2080] as usize;
        assert_eq!(status, base + (pages + 1) * PAGE);
        let ring = words(model.ggtt(context[9] as usize), context[7] as usize / 4);
        assert_eq!(ring[0], if self.broadwell { 0x04000000 } else { 0x04000001 });
        let invalidate = if self.broadwell { 1 } else {
            assert_eq!(&ring[1..7], &[0x7a000004, 0, 0, 0, 0, 0]);
            7
        };
        assert_eq!(&ring[invalidate..invalidate+6], &[0x7a000004, 0x01144c1c, (wa + PAGE - 56) as u32, 0, 0, 0]);
        let start = ring.iter().position(|&v| v == 0x18800101).unwrap();
        let privileged = ring.iter().filter(|&&v| v == 0x18800001).count();
        assert_eq!(privileged, usize::from(id == 1));
        if id == 1 {
            let address = wa + PAGE;
            assert_eq!(&ring[start-4..start], &[0x18800001, address as u32, 0, 0]);
            let state = words(model.ggtt(address), PAGE / 4);
            let (select, sba, end) = if self.broadwell {
                (0x69040000, 485, 873)
            } else {
                (0x69040300, 489, 885)
            };
            assert_eq!(state[6], select);
            assert_eq!(state[sba] >> 16, 0x6101);
            for index in [1, 4, 6, 10] {
                assert_eq!(&state[sba + index..][..2], &[address as u32 | 1, 0]);
            }
            assert_eq!(&state[end-7..=end], &[0x7b000005, 4, 1, 0, 1, 0, 0, 0x05000000]);
            let data = (end + 1).next_multiple_of(16);
            let cc = state.iter().position(|&x| x == 0x780e0000).unwrap();
            assert_eq!(state[cc+1], (data * 4) as u32 | 1);
            assert_eq!(&state[data+2..data+6], &[1.0f32.to_bits(); 4]);
            assert!(state[data+6..].iter().all(|&x| x == 0));
        }
        if id == 1 && self.broadwell {
            assert_eq!(start, 43);
            assert_eq!(&ring[13..17], &[0, 0x11000011, 0x20c0, 0x00800080]);
            let hdc = if model.regs[&0x9120] == 1 << 25 { 0x08300830 } else { 0x48304830 };
            assert!(ring[17..start].windows(2).any(|p| p == [0x7300, hdc]));
            assert!(!ring[17..start].contains(&0x2580));
        } else if id == 1 {
            assert!(start == 49 || start == 53);
            assert_eq!(&ring[13..19], &[0x7a000004, 0x100020, 0, 0, 0, 0]);
            assert_eq!(&ring[19..23], &[0, 0x11000011, 0x2580, 0x00070004]);
            assert!(ring[23..start].windows(2).any(|p| p == [0x7300, 0x80308030]));
        } else {
            assert_eq!(start, invalidate + 6);
        }
        if self.broadwell {
            assert!(!ring[..start].contains(&0x04000001));
        }
        let ring = &ring[start - 1..];
        let irq_offset = if self.broadwell {
            assert_eq!(&ring[16..18], &[0x04000001, 0]);
            18
        } else { 16 };
        assert_eq!(ring.len(), irq_offset + if msi { 2 } else { 0 });
        if msi {
            assert_eq!(model.regs[&0x4430c], 1);
            assert_eq!(model.regs[&0x44304], !1);
            assert_eq!(model.regs[&0x20a8], !1);
            assert_eq!(&ring[irq_offset..], &[0x01000000, 0]);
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
        assert_eq!(&ring[..2], &[0, 0x18800101]);
        assert_eq!(batch >> 47, 0x1ffff);
        assert_eq!(batch & (PAGE - 1), (job as usize - 1) * 64);
        // A stalled cache flush and a distinct GGTT post-sync write,
        // including in polling mode. Only the latter may name the fence.
        assert_eq!(&ring[4..10], &[0x7a000004, 0x00141021, 0, 0, 0, 0]);
        let write = &ring[10..16];
        assert_eq!(
            write,
            &[0x7a000004, 0x01104080, (status + 512) as u32, 0, id, 0]
        );
        // Walk each page table independently. The ring, context and
        // completion storage must be inaccessible via this batch's VM.
        let (zero, writable) = model.translation(root, 0).expect("RCS scratch page");
        assert!(!writable);
        for address in (base..base + (25 + 12 * 22) * PAGE).step_by(PAGE) {
            assert_eq!(model.translation(root, address), Some((zero, false)));
        }
        let batch_page = batch & !(PAGE - 1);
        let expected_dest = batch_page + PAGE;
        for local in [zero, model.ppgtt(root, batch_page), model.ppgtt(root, expected_dest)] {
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
        let start = model.ppgtt(root, expected_dest) as *mut u32;
        // Check CPU writes to both lines before either modeled store.
        unsafe {
            assert_eq!(start.read_volatile(), !packet[3]);
            assert_eq!(start.add(1).read_volatile(), job);
            assert_eq!(start.add(PAGE / 4 - 2).read_volatile(), !job);
            assert_eq!(start.add(PAGE / 4 - 1).read_volatile(), !packet[7]);
        }
        if self.fault == Fault::LostCpuWrite {
            unsafe { start.add(PAGE / 4 - 2).write(0) };
        }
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
            let fence = model.ggtt(write[2] as usize) as *mut u32;
            assert_eq!(unsafe { fence.read() }, 0);
            let value = if id == 7 && self.fault == Fault::StaleFence {
                1
            } else {
                write[4]
            };
            unsafe { fence.write(value) };
        }
        model.regs.insert(
            0x209c,
            match self.fault {
                Fault::InvalidMode => u32::MAX,
                Fault::StopTimeout => 0,
                _ => 1 << 9,
            },
        );
        if !matches!(self.fault, Fault::NoContextSave | Fault::NoResetAck | Fault::StopRejected) {
            // Each single-element list first reports IDLE_TO_ACTIVE.
            // Include misleading fields that must never be interpreted as
            // completion, then advance again through the six-entry ring.
            let active = (2 * (job - 1)) % 6;
            let first = 0x2370 + active as usize * 8;
            model.regs.insert(first, 0x19);
            model.regs.insert(first + 4, id);
            let status = match self.fault {
                Fault::MisleadingIdleEvent => 0x11,
                Fault::WrongSwitch(kind) => 0x10 | kind,
                _ => 0x18,
            };
            let slot = active + 1;
            let entry = 0x2370 + slot as usize * 8;
            let saved = if id == 7 && self.fault == Fault::StaleContext {
                1
            } else {
                id
            };
            model.regs.insert(entry, status);
            model.regs.insert(entry + 4, saved);
            model.regs.insert(0x23a0, if self.fault == Fault::InvalidCompletion { 7 } else { slot });
        }
    }
}

impl Registers for Render {
    fn read(&self, offset: Word) -> u32 {
        if matches!(offset, 0x145998 | 0xa01c | 0xa008) {
            assert!(!self.broadwell);
        }
        if self.port.len() == 8 * 4 {
            match (self.fault, offset) {
                (Fault::Runtime(Incident::Moving), 0x2074) => {
                    let mut model = self.hardware.0.borrow_mut();
                    let counter = model.regs.entry(offset).or_default();
                    *counter += 4;
                    return *counter;
                }
                (Fault::Runtime(Incident::BadHwsp), 0x2080) if self.resets == 2 => return 0,
                _ => {}
            }
        }
        if let Fault::SetupReadback(register, value) = self.fault {
            if register == offset {
                return value;
            }
        }
        if self.fault == Fault::LongShader && offset == 0x209c && !self.port.is_empty() {
            let model = self.hardware.0.borrow();
            if model.poll_delay != 0 && model.regs[&offset] & (1 << 8) == 0 {
                return 0;
            }
        }
        if offset == 0x23a0 && !self.port.is_empty() {
            let mut model = self.hardware.0.borrow_mut();
            if model.poll_delay != 0 {
                model.poll_delay -= 1;
                return 5; // CSB has not published the first completion yet.
            }
        }
        if matches!((self.fault, offset), (Fault::BatchAccess, 0x24e0) | (Fault::StaleAccess, 0x24fc)) {
            return self.hardware.read(offset) ^ (1 << 28);
        }
        if matches!((self.fault, offset), (Fault::CachePolicy, 0xc808) | (Fault::L3Policy, 0xb09c)) {
            return u32::MAX;
        }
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
            0x209c => {
                let previous = model.regs.get(&offset).copied().unwrap_or(0);
                if !matches!(self.fault, Fault::StopRejected | Fault::Runtime(Incident::StopRejected)) {
                    let mask = value >> 16;
                    model.regs.insert(offset, previous & !mask | value & mask);
                }
            }
            0x20d0 => {
                if value & 1 != 0 {
                    let expected = if matches!(self.fault, Fault::Runtime(_)) { 0x100 } else { 0x300 };
                    assert_eq!(model.regs[&0x209c] & 0x300, expected);
                    if self.fault == Fault::Runtime(Incident::MovingOnAck) {
                        model.regs.insert(0x2140, 8);
                    }
                    assert_ne!(model.regs[&0x209c], u32::MAX);
                }
                let ready = value & 1 != 0 && !matches!(self.fault, Fault::NoResetAck | Fault::Runtime(Incident::NoAck));
                model.regs.insert(offset, if ready { 3 } else { 0 });
            }
            0x941c => {
                assert_eq!(value, 2);
                assert_eq!(model.regs[&0x20d0], 3);
                self.resets += 1;
                if self.resets == 2 && matches!(self.fault, Fault::Runtime(_)) {
                    if self.fault != Fault::Runtime(Incident::StuckRing) {
                        model.regs.insert(0x203c, 0);
                    }
                    model.regs.extend([(0x209c, 0x300), (0x2080, 0), (0x23a0, 0), (0x229c, 0)]);
                }
            }
            0x4094 => {
                assert_eq!(self.resets, 2);
                assert_eq!(value, 0xd0);
                if self.fault != Fault::Runtime(Incident::FaultStuck) {
                    model.regs.insert(offset, value);
                }
            }
            0xa008 if !self.broadwell => {
                model.writes.push((offset, value));
                if model.dropped_setup_write != Some(offset) {
                    model.regs.insert(offset, value);
                }
            }
            0x44308 => {
                assert_eq!(model.regs[&0x44200], 0);
                assert_eq!(value, 1);
                *model.regs.get_mut(&offset).unwrap() &= !value;
            }
            0x20d4 | 0x20e0 if !self.broadwell => {
                let previous = model.regs.get(&offset).copied().unwrap_or(0);
                let mask = value >> 16;
                model.regs.insert(offset, previous & !mask | value & mask);
            }
            0xfdc | 0x4090 | 0x4ddc | 0x4ab8 | 0x4ab0 | 0xb004 | 0xb008 | 0xb118 | 0xb11c
                if !self.broadwell => {
                model.regs.insert(offset, value);
            }
            0xc800..=0xc8fc | 0xb020..=0xb09c | 0x44200 | 0x44304 | 0x4430c | 0x2000..=0x2fff => {
                model.regs.insert(offset, value);
            }
            0x4090 | 0x9430 | 0x9400 | 0x9424 | 0xb100 if self.broadwell => {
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
        if self.fault != Fault::LostMapping || value == 0 {
            self.hardware.write_pte(index, value);
        }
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
fn inconsistent_status_page_or_ring_readback_releases_only_unposted_rcs_pages() {
    for (reg, value) in [
        (0x2080, 0),
        (0x2080, u32::MAX),
        (0x229c, 0),
        (0x229c, u32::MAX),
        (0x209c, 1 << 8),
        (0x209c, u32::MAX),
        (0x23a0, 4),
        (0x23a0, u32::MAX),
    ] {
        let (mut hw, owner, topology) = Render::setup(Fault::SetupReadback(reg, value));
        let before = hw.hardware.0.borrow().ggtt.clone();
        use nanami_uapi::gpu::renderer::StartupFailure::*;
        let mut stage = Engine;
        let pat = owner.render_policy(&mut hw).unwrap();
        assert!(matches!(
            rcs::prepare_awake(&mut hw, 8192, 0, &topology, pat, &mut stage),
            Err(RequestError::Protocol)
        ), "register {reg:#x} value {value:#x}");
        assert_eq!(stage, match reg {
            0x2080 => StatusPage,
            0x229c => ExecutionLists,
            0x209c => CommandParser,
            0x23a0 => StatusPointer,
            _ => unreachable!(),
        });
        assert_eq!(hw.hardware.0.borrow().ggtt, before);
        assert!(hw.port.is_empty());
        assert_eq!(hw.resets, 0);
    }
}

#[test]
fn render_setup_identifies_the_first_failed_precondition_without_a_submission() {
    use nanami_uapi::gpu::renderer::StartupFailure::*;
    for (fault, pages, expected) in [
        (Fault::SetupReadback(0x203c, 1), 8192, Engine),
        (Fault::SetupReadback(0x4090, u32::MAX), 8192, Workarounds),
        (Fault::BatchAccess, 8192, BatchRegisters),
        (Fault::StaleAccess, 8192, BatchRegisters),
        (Fault::CachePolicy, 8192, ObjectPolicy),
        (Fault::L3Policy, 8192, ObjectPolicy),
        (Fault::None, 4, AddressSpace),
        (Fault::LostMapping, 8192, ContextMapping),
    ] {
        let (mut hw, owner, topology) = Render::setup(fault);
        let mut stage = Firmware;
        let pat = owner.render_policy(&mut hw).unwrap();
        assert!(rcs::prepare_awake(&mut hw, pages, 0, &topology, pat, &mut stage).is_err());
        assert_eq!(stage, expected);
        assert!(hw.port.is_empty());
    }
}

#[test]
fn only_a_switch_to_idle_can_retire_a_single_element_list() {
    for kind in [0, 1, 2, 4, 9, 10, 12, 15] {
        let (mut hw, owner, topology) = Render::setup(Fault::WrongSwitch(kind));
        assert_eq!(
            rcs::probe(&mut hw, 8192, 0, &topology, &owner, rcs::Probe::Poll),
            Err(RequestError::Transport),
            "switch type {kind:#x}"
        );
        assert_eq!(hw.port.len(), 4);
    }
}

#[test]
fn render_frequency_sample_requires_good_caps_and_retirement() {
    use nanami_uapi::gpu::{renderer::QueueFrequency, venus::QUEUE_FREQUENCY};
    let counters = rcs::Counters::default();
    let query = [QUEUE_FREQUENCY, 0, 0, 0];
    let caps = 6 << 16 | 15 << 8 | 22;
    assert_eq!(counters.query(query), None);
    for (fault, cap, actual, request, valid) in [
        (Fault::None, caps, 59 << 23 | 0x5a, 60 << 23, true),
        (Fault::None, caps, 0, 60 << 23, false),
        (Fault::None, caps, u32::MAX, 60 << 23, false),
        (Fault::None, caps, 59 << 23, u32::MAX, false),
        (Fault::None, 0, 59 << 23, 60 << 23, false),
        (Fault::None, u32::MAX, 59 << 23, 60 << 23, false),
        (Fault::None, 22 << 16 | 6, 59 << 23, 60 << 23, false),
        (Fault::NoFence, caps, 59 << 23, 60 << 23, false),
    ] {
        let (mut hw, owner, topology) = Render::setup(fault);
        let queue = rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap();
        let registers = [(0x145998, cap), (0xa01c, actual), (0xa008, request)];
        hw.hardware.0.borrow_mut().regs.extend(registers);
        let res = rcs::with_device(&mut hw, queue, 0, rcs::Probe::Poll, 2 * PAGE, &counters, |_| Ok(()));
        assert_eq!(res.is_ok(), fault == Fault::None);
        for (addr, value) in registers {
            assert_eq!(hw.read(addr), value);
        }
        hw.hardware.0.borrow_mut().regs.clear();
        assert_eq!(counters.query([query[0], 0, 1, 0]), None);
        let expected = valid.then_some(QueueFrequency {
            samples: 1, last: 983, requested: 1000, minimum: 300, rated: 1100, peak: 983, mean: 983,
        });
        let result = counters.query(query);
        assert_eq!(result, expected.map(QueueFrequency::encode));
        assert_eq!(result.and_then(|(a, b)| QueueFrequency::decode(a, b)), expected);
    }
}

#[test]
fn coffee_lake_requests_stay_in_the_fused_range_and_park_after_the_last_completion() {
    use nanami_uapi::{
        gpu::renderer::{Activity, QueueFault},
        intel_graphics::{Generation, Platform},
    };
    const CAPS: u32 = 6 << 16 | 15 << 8 | 22;
    const REQUEST: Word = 0xa008;
    const FIRMWARE: u32 = 21 << 23;
    const RATED: u32 = 66 << 23;
    let (mut hw, owner, topology) = Render::setup(Fault::None);
    let raw = hw.hardware.0.clone();
    raw.borrow_mut().local_clock = true;
    let queue = rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap();
    let stats = rcs::Counters::default();
    rcs::with_device(&mut hw, queue, 0, rcs::Probe::Poll, 2 * PAGE, &stats, |vm| {
        let engine = vm.engine();
        let set = |caps, request| {
            raw.borrow_mut().regs.extend([(0x145998, caps), (REQUEST, request)]);
        };
        let current = || raw.borrow().regs[&REQUEST];
        let issued = || raw.borrow().writes.iter().filter(|(r, _)| *r == REQUEST).count();
        let submit = |ms: Word, count| {
            raw.borrow_mut().clock_ns = ms * 1_000_000;
            stats.activity.set(Activity {
                completed: count, submitted: count, ..Activity::default()
            });
        };
        for (caps, initial) in [
            (0, 0), (u32::MAX, 0), (22 << 16 | 6, 0), (6 << 16 | 25 << 8 | 22, 0),
            (6 << 16 | 15 << 8 | 86, 0), (CAPS, u32::MAX), (CAPS, 1),
            (CAPS, 17 << 23), (CAPS, RATED), (CAPS, 70 << 23),
        ] {
            set(caps, initial);
            assert!(engine.demand(topology.platform).is_none());
            assert_eq!(current(), initial);
        }
        set(CAPS, FIRMWARE);
        for platform in [Platform::Broadwell, Platform::Gen9(Generation::KabyLake)] {
            assert!(engine.demand(platform).is_none());
        }
        assert_eq!(issued(), 0);
        raw.borrow_mut().local_clock = false;
        assert!(engine.demand(topology.platform).is_none());
        raw.borrow_mut().local_clock = true;
        // Even an already validated request may have changed by the first burst.
        let mut demand = engine.demand(topology.platform);
        let saved = stats.activity.get();
        submit(1, saved.completed + 2);
        set(CAPS, 0);
        engine.update_demand(&mut demand, |_| Ok(()));
        assert!(demand.is_none());
        assert_eq!(issued(), 0);
        set(CAPS, FIRMWARE);
        stats.activity.set(saved);
        let mut demand = engine.demand(topology.platform);
        assert!(demand.is_some());
        let never = |_| panic!("unexpected alarm");
        // Isolated jobs and unrelated display events leave the request alone.
        for (t, count) in [(1, 7), (3, 8), (57, 9), (58, 9)] {
            submit(t, count);
            engine.update_demand(&mut demand, never);
        }
        assert_eq!(issued(), 0);
        submit(73, 10);
        engine.update_demand(&mut demand, |alarm| {
            assert_eq!(current(), FIRMWARE);
            assert_eq!(alarm, 113_001_000);
            Ok(())
        });
        assert_eq!(current(), RATED);
        for (ms, count) in [(75, 10), (97, 25), (111, 26)] {
            submit(ms, count);
            engine.update_demand(&mut demand, never);
        }
        submit(113, 26);
        engine.update_demand(&mut demand, |alarm| {
            assert_eq!(alarm, 151_001_000);
            Ok(())
        });
        assert_eq!(issued(), 1);
        submit(151, 26);
        engine.update_demand(&mut demand, never);
        assert_eq!(current(), FIRMWARE);
        assert_eq!(issued(), 2);
        // Do not raise the request if we have no way to wake up at idle.
        submit(240, 30);
        engine.update_demand(&mut demand, |_| Err(RequestError::Transport));
        assert_eq!(current(), FIRMWARE);
        assert!(demand.is_none());
        for failure in 0..6 {
            set(CAPS, 0);
            submit(300, 32);
            let mut demand = engine.demand(topology.platform);
            submit(330, 34);
            engine.update_demand(&mut demand, |_| Ok(()));
            assert_eq!(current(), RATED);
            submit(380, 35);
            match failure {
                0 => stats.activity.set(Activity { fault: QueueFault::EngineReset, ..stats.activity.get() }),
                1 => raw.borrow_mut().local_clock = false,
                2 => set(CAPS, FIRMWARE), // ownership changed, leave the new request alone
                3 => submit(380, 36), // failure to renew
                4 => raw.borrow_mut().dropped_setup_write = Some(REQUEST),
                _ => {
                    engine.stop_demand(demand);
                    assert_eq!(current(), 0);
                    continue;
                }
            }
            engine.update_demand(&mut demand, |_| Err(RequestError::Transport));
            assert!(demand.is_none());
            let expected = match failure { 2 => FIRMWARE, 4 => RATED, _ => 0 };
            assert_eq!(current(), expected);
            raw.borrow_mut().local_clock = true;
            raw.borrow_mut().dropped_setup_write = None;
        }
        Ok(())
    }).unwrap();
}

#[test]
fn queue_stop_report_keeps_the_last_evidence_across_reset() {
    use nanami_uapi::gpu::{renderer::{QueueStall, StallReason::*}, venus::QUEUE_STALL};
    for (fault, reason, waits, fence, saved, idle) in [
        (Fault::NoFence, Timeout, 200, false, true, true),
        (Fault::NoContextSave, Timeout, 200, true, false, true),
        (Fault::MisleadingIdleEvent, Timeout, 200, true, false, true),
        (Fault::InvalidMode, Timeout, 200, true, true, false),
        (Fault::StopTimeout, Timeout, 200, true, true, false),
        (Fault::InvalidCompletion, InvalidCompletion, 0, true, false, true),
        (Fault::NoFence, TimerFailed, 0, false, true, true),
    ] {
        let (mut hw, owner, topology) = Render::setup(fault);
        let queue = rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap();
        let counters = rcs::Counters::default();
        let query = [QUEUE_STALL, 0, 0, 0];
        assert_eq!(counters.query(query), None);
        {
            let mut m = hw.hardware.0.borrow_mut();
            m.fail_next_sleep = reason == TimerFailed;
            m.regs.insert(0x4094, if !fence { 1 } else { 0xffff_fffe });
            m.regs.insert(0x20b8, if !saved { 4 } else { 0 });
        }
        assert_eq!(
            rcs::with_device(&mut hw, queue, 0, rcs::Probe::Poll, 2 * PAGE, &counters, |_| Ok(())),
            Err(RequestError::Transport)
        );
        hw.hardware.0.borrow_mut().regs.clear();
        assert_eq!(counters.query([QUEUE_STALL, 0, 1, 0]), None);
        let (s, n) = counters.query(query).unwrap();
        assert_eq!(
            QueueStall::decode(s, n),
            Some(QueueStall {
                reason, sleeps: waits, fence, context_saved: saved, idle,
                address_fault: !fence, engine_error: !saved, unreadable: fault == Fault::InvalidMode,
            })
        );
    }
}

#[test]
fn incomplete_fences_or_saves_only_request_render_reset_and_keep_dma_pinned() {
    for fault in [
        Fault::NoFence,
        Fault::NoContextSave,
        Fault::MisleadingIdleEvent,
        Fault::InvalidMode,
        Fault::NoResetAck,
        Fault::StopTimeout,
        Fault::StopRejected,
    ] {
        let (mut hw, owner, topology) = Render::setup(fault);
        let base = gen9::free_span(&hw, 8192, 24).unwrap();
        assert_eq!(
            rcs::probe(&mut hw, 8192, 0, &topology, &owner, rcs::Probe::Poll),
            Err(RequestError::Transport)
        );
        let refused = matches!(fault, Fault::NoResetAck | Fault::InvalidMode
            | Fault::StopTimeout | Fault::StopRejected);
        assert_eq!(hw.resets, if refused { 0 } else { 2 });
        assert_eq!(hw.read(0x20d0), 0);
        for page in base..base + 24 {
            assert_ne!(hw.pte(page) & 1, 0);
        }
    }
}

#[test]
fn only_a_new_stopped_private_fault_can_release_the_aborted_session() {
    use exec::{Binding, Completion, ExecBuffer, Point};
    use Incident::*;
    for incident in [
        PrivateFault, Msi, WrongOwner, Sticky, OtherEngine, Global, MissingWake, BusyIrq, StopRejected,
        Moving, MovingOnAck, NoAck, StuckRing, FaultStuck, BadHwsp, BadReadback,
    ] {
        let (mut hw, owner, topology) = Render::setup(Fault::Runtime(incident));
        let queue = rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap();
        let raw = hw.hardware.0.clone();
        let stats = rcs::Counters::default();
        let mut irq = Delivery { fault: Fault::Runtime(incident), actions: vec![] };
        let mode = if incident == Msi {
            rcs::Probe::Interrupt(&mut irq)
        } else {
            rcs::Probe::Poll
        };
        rcs::with_device(&mut hw, queue, 0, mode, 8 * PAGE, &stats, |vm| {
            assert!(vm.drained());
            stats.enable_recovery(&topology);
            {
                let mut model = raw.borrow_mut();
                for offset in [0xa188, 0x130044, 0xa278, 0xd84] {
                    *model.regs.entry(offset).or_default() |= 1;
                }
                if incident == Sticky {
                    model.regs.insert(0x4094, 0xd1);
                }
            }
            let mut client = mesa::Client::default();
            let (handle, sync) = vm.with_client(&mut client, |vm| {
                let (handle, _) = vm.create(PAGE).unwrap();
                let sync = vm.create_sync(Completion::Binary(false)).unwrap();
                vm.upload(handle, 0, &0x0500_0000u32.to_le_bytes()).unwrap();
                (handle, sync)
            })?;
            let batch = ExecBuffer {
                context: 1,
                flags: exec::NO_RELOC | exec::HANDLE_LUT | exec::FENCE_ARRAY,
                batch_start: 0, batch_length: 8,
                objects: &[Binding::new(handle, 0x20_0000, softpin::PINNED | softpin::ADDRESS_48, PAGE)],
                points: &[Point { handle: sync, value: 0, flags: exec::SIGNAL }],
            };
            let attempt = vm.with_client(&mut client, |vm| vm.execute(&batch))?;
            assert_eq!(attempt, Err(RequestError::Transport), "{incident:?}");
            let reset = matches!(incident, PrivateFault | Msi | BadReadback);
            assert_eq!(client.aborted(), reset, "{incident:?}");
            assert_eq!(vm.lost(), !reset, "{incident:?}");
            assert_eq!(stats.activity.get().submitted, 8);
            assert_eq!(stats.activity.get().completed, 7);
            let check = stats.recheck(vm, |vm| {
                assert!(reset);
                assert_eq!(stats.activity.get().completed, 14);
                assert!(!vm.drained()); // aborted client still owns both handles
                if incident == BadReadback { return Err(RequestError::Protocol); }
                Ok(())
            });
            assert_eq!(vm.lost(), !matches!(incident, PrivateFault | Msi));
            if matches!(incident, PrivateFault | Msi) {
                assert_eq!(check, Ok(true));
                assert_eq!(stats.recheck(vm, |_| panic!()), Ok(false));
                vm.with_client(&mut client, |vm| {
                    assert_eq!(vm.query_sync(sync), Ok(Completion::Binary(false)));
                    assert_eq!(vm.execute(&batch), Err(RequestError::Transport));
                    vm.destroy_sync(sync).unwrap();
                    vm.close(handle).unwrap();
                })?;
                assert!(vm.drained());
            } else {
                assert_eq!(check.is_err(), incident == BadReadback);
                assert!(vm.with_client(&mut client, |vm| vm.close(handle))?.is_err());
                assert!(!vm.drained());
            }
            Ok(())
        }).unwrap();
        assert_eq!(hw.read(0x20d0), 0, "{incident:?}");
        let gdrst = matches!(incident, PrivateFault | Msi | StuckRing | FaultStuck | BadHwsp | BadReadback);
        assert_eq!(hw.resets, if gdrst { 2 } else { 0 }, "{incident:?}");
        let jobs = if matches!(incident, PrivateFault | Msi | BadReadback) { 15 } else { 8 };
        assert_eq!(hw.port.len(), jobs * 4, "{incident:?}");
        assert_eq!(stats.activity.get().interrupts, if incident == Msi { 14 } else { 0 });
        assert_eq!(hw.read(0x44200), 0);
        assert_eq!(hw.read(0x44308), if incident == BusyIrq { 4 } else { 0 });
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
    for fault in [Fault::ShortStore, Fault::StrayStore, Fault::LostCpuWrite, Fault::StaleOutput] {
        let (mut hw, owner, topology) = Render::setup(fault);
        let queue = rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap();
        let counters = rcs::Counters::default();
        assert_eq!(
            rcs::with_device(&mut hw, queue, 0, rcs::Probe::Poll, 2 * PAGE, &counters, |_| Ok(())),
            Err(RequestError::Protocol)
        );
        assert_eq!(hw.resets, 0);
        let stale = fault == Fault::StaleOutput;
        let batch = if stale { 7 } else { 1 };
        assert_eq!(counters.activity.get().completed, batch);
        assert_eq!(counters.memory_failure.get(), Some(nanami_uapi::gpu::renderer::StartupFailure::Memory {
            batch,
            first_ok: !stale,
            last_ok: !stale && fault != Fault::ShortStore,
            neighbors_ok: fault != Fault::LostCpuWrite,
            interior_ok: fault != Fault::StrayStore,
        }));
    }
}

#[test]
fn probe_requires_ownership_forcewake_and_an_idle_gt() {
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
    let (_, _, topology) = Render::setup(Fault::None);
    let mut hw = reset();
    let owner = blt::Engine::new(&mut hw, 8192, 0).unwrap();
    assert_eq!(
        rcs::probe(&mut hw, 8192, 0, &topology, &owner, rcs::Probe::Poll),
        Err(RequestError::Unsupported)
    );
}

#[test]
fn broadwell_submissions_have_distinct_contexts_and_no_gen9_cache_programming() {
    for mask in [1, 3] {
        let (mut hw, _, _) = Render::setup(Fault::None);
        hw.broadwell = true;
        hw.hardware.write(0x9120, mask << 25);
        hw.write(0x9424, 1);
        let topology = topology::Topology::read(&hw.hardware, topology::Platform::Broadwell, 1).unwrap();
        let pat = crate::ppgtt::pat(&mut hw, false).unwrap();
        hw.write(0x24d0, 0xfeed);
        let queue = rcs::prepare_awake(
            &mut hw, 8192, 0, &topology, pat, &mut nanami_uapi::gpu::renderer::StartupFailure::Engine,
        ).unwrap();
        assert_eq!(hw.read(0x24d0), 0xfeed);
        let counters = rcs::Counters::default();
        rcs::with_device(&mut hw, queue, 0, rcs::Probe::Poll, 2 * PAGE, &counters, |_| Ok(())).unwrap();
        assert_eq!(counters.activity.get().submitted, 7);
        assert_eq!(counters.activity.get().completed, 7);
        assert!(!counters.activity.get().interrupt_mode);
        assert_eq!(counters.activity.get().interrupts, 0);
        assert_eq!(hw.port.len(), 7 * 4);
    }
}

#[test]
#[ignore = "compares the private GGTT page with the Linux v6.12 Gen8/9 reference"]
fn intel_initial_state_matches_relocated_reference_pages() {
    use execlist::render::{Bank, Policy};
    let root = std::path::PathBuf::from(std::env::var_os("NANAMI_I915_GT").unwrap());
    for gen in [8, 9] {
        let source = std::fs::read_to_string(root.join(format!("gen{gen}_renderstate.c"))).unwrap();
        let words = |name| {
            let (_, rest) = source.split_once(name).unwrap();
            let (array, _) = rest.split_once("};").unwrap();
            array.lines().filter_map(|line| {
                let literal = line.trim_start().strip_prefix("0x")?.split_once(',')?.0;
                Some(u32::from_str_radix(literal, 16).unwrap())
            }).collect::<Vec<_>>()
        };
        let relocations = words("null_state_relocs[] = {");
        let batch = words("null_state_batch[] = {");
        assert_eq!(relocations.len(), 4);
        assert!(batch.len() <= PAGE / 4);
        let (mut hw, _, mut topology) = Render::setup(Fault::None);
        if gen == 8 {
            hw.hardware.write(0x9120, 1 << 25);
            topology = topology::Topology::read(&hw.hardware, topology::Platform::Broadwell, 1).unwrap();
        }
        let bytes = Bank::required(topology.platform);
        for gpu in [PAGE, 0x2000_0000, (1usize << 32) - bytes] {
            let policy = Policy::new(&topology).unwrap();
            let (_, memory) = request_dma(bytes).unwrap();
            let bank = unsafe { Bank::new(policy, memory, gpu) };
            let commands = bank.commands(0x1000, 0x2000, 1);
            let ring = commands.words(false);
            let start = ring.iter().position(|&word| word == 0x18800001).unwrap();
            let address = ring[start + 1] as usize;
            assert_eq!(address % PAGE, 0);
            assert!(address >= gpu && address + PAGE <= gpu + bytes);
            let local = memory + (address - gpu);
            let data = unsafe { std::slice::from_raw_parts(local as *const u32, PAGE / 4) };
            let mut expected = batch.clone();
            expected.resize(PAGE / 4, 0);
            for &offset in &relocations {
                expected[offset as usize / 4] += address as u32;
            }
            for (i, (&actual, want)) in data.iter().zip(expected).enumerate() {
                assert_eq!(actual, want, "Gen{gen} address={address:#x} dword {i}");
            }
        }
    }
}

#[test]
fn gen9_limits_batch_registers_and_clears_inherited_permissions() {
    use nanami_uapi::intel_graphics::Generation::*;
    for (gen, extra) in [(CoffeeLake, 0x1000_2349), (KabyLake, 0xb118), (Skylake, 0xb118)] {
        let (mut hw, owner, mut topology) = Render::setup(Fault::None);
        topology.platform = topology::Platform::Gen9(gen);
        for slot in 0..12 {
            hw.write(0x24d0 + 4 * slot, 0x1234);
        }
        rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap();
        let access: Vec<_> = (0..12).map(|slot| hw.read(0x24d0 + 4 * slot)).collect();
        assert_eq!(access[..5], [0x2248, 0x2580, 0x7014, 0x7304, extra]);
        assert_eq!(access[5..], [0x2094; 7]);
    }
    for fault in [Fault::BatchAccess, Fault::StaleAccess] {
        let (mut hw, owner, topology) = Render::setup(fault);
        assert!(matches!(rcs::prepare(&mut hw, 8192, 0, &topology, &owner),
                         Err(RequestError::Protocol)));
        assert!(hw.port.is_empty());
        assert_eq!(hw.read(0xc800), 0);
    }
}

#[test]
fn render_clock_and_cache_policies_follow_fuses_before_the_first_batch() {
    use nanami_uapi::intel_graphics::Generation::*;
    for (part, mask) in [(CoffeeLake, 1), (KabyLake, 3), (Skylake, 5), (Skylake, 7)] {
        let (mut hw, owner, _) = Render::setup(Fault::None);
        hw.hardware.write(0x9120, (mask << 25) | (8 << 20));
        let topology = topology::Topology::read(&hw.hardware, topology::Platform::Gen9(part), 2).unwrap();
        rcs::probe(&mut hw, 8192, 0, &topology, &owner, rcs::Probe::Poll).unwrap();
        assert_eq!(hw.port.len(), 7 * 4);
    }
    for fault in [Fault::CachePolicy, Fault::L3Policy] {
        let (mut hw, owner, topology) = Render::setup(fault);
        assert_eq!(rcs::probe(&mut hw, 8192, 0, &topology, &owner, rcs::Probe::Poll), Err(RequestError::Protocol));
        assert!(hw.port.is_empty());
    }
}

struct Delivery {
    fault: Fault,
    actions: Vec<&'static str>,
}
impl rcs::Message for Delivery {
    fn enable(&mut self) -> Result<bool, RequestError> {
        self.actions.push("enable");
        match self.fault {
            Fault::NoMsi => Ok(false),
            Fault::SetupError => Err(RequestError::Protocol),
            _ => Ok(true),
        }
    }
    fn wait(&mut self, _: Word, active: &dyn Fn() -> bool) -> Result<(), RequestError> {
        assert!(!active());
        self.actions.push("wait");
        if self.fault == Fault::NoMessage
            || (self.fault == Fault::Runtime(Incident::Msi) && self.actions.len() == 9)
        {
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
fn rcs_local_retirement_clock_excludes_unmeasured_jobs_and_counts_late_context_saves() {
    for (clock, polls, timed, delayed) in [(false, 0, 0, 0), (true, 0, 7, 0), (true, 100, 7, 1)] {
        let (mut hw, owner, topology) = Render::setup(Fault::None);
        hw.hardware.0.borrow_mut().local_clock = clock;
        let queue = rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap();
        hw.hardware.0.borrow_mut().poll_delay = polls;
        let counters = rcs::Counters::default();
        rcs::with_device(&mut hw, queue, 0, rcs::Probe::Poll, 2 * PAGE, &counters, |_| Ok(())).unwrap();
        let timing = counters.timing.get();
        assert_eq!(counters.activity.get().completed, 7);
        assert_eq!((timing.samples, timing.delayed), (timed, delayed));
        assert_eq!(timing.total_ns, (u64::from(timed) + polls as u64) * 1_000);
    }
}

#[test]
fn polling_only_extends_for_the_active_fault_free_render_descriptor() {
    use nanami_uapi::gpu::{renderer::QueueStall, venus::QUEUE_STALL};
    for (polls, id, fault, error, timeout) in [
        (450, 1, 0, 0, None),
        (500, 1, 0, 0, None), // CSB advances during the second active check
        (450, 2, 0, 0, Some(200)),
        (450, 1, 1, 0, Some(200)),
        (450, 1, 0, 4, Some(200)),
        (3000, 1, 0, 0, Some(2000)),
    ] {
        let (mut hw, owner, topology) = Render::setup(Fault::LongShader);
        hw.hardware.0.borrow_mut().local_clock = true;
        let queue = rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap();
        let before = hw.hardware.0.borrow().sleeps;
        {
            let mut model = hw.hardware.0.borrow_mut();
            model.regs.extend([(0x2238, id), (0x4094, fault), (0x20b0, error)]);
            model.poll_delay = polls;
        }
        let counters = rcs::Counters::default();
        let result = rcs::with_device(&mut hw, queue, 0, rcs::Probe::Poll, 2 * PAGE, &counters, |_| Ok(()));
        let stall = counters.query([QUEUE_STALL, 0, 0, 0]).and_then(|(a, b)| QueueStall::decode(a, b));
        assert_eq!(stall.map(|s| s.sleeps), timeout);
        if timeout.is_some() {
            assert_eq!(result, Err(RequestError::Transport));
            assert_eq!(counters.activity.get().completed, 0);
        } else {
            result.unwrap();
            assert!(hw.hardware.0.borrow().sleeps - before > 300);
            assert_eq!(counters.activity.get().completed, 7);
        }
    }
}

#[test]
fn msi_wait_time_counts_as_latency_but_does_not_consume_the_context_save_poll_budget() {
    struct Interrupt;
    impl rcs::Message for Interrupt {
        fn enable(&mut self) -> Result<bool, RequestError> { Ok(true) }
        fn wait(&mut self, _: Word, active: &dyn Fn() -> bool) -> Result<(), RequestError> {
            if active() {
                MODEL.with(|model| {
                    let mut model = model.borrow_mut();
                    model.clock_ns += 300_000_000;
                    model.poll_delay = 0;
                });
                assert!(!active());
            }
            MODEL.with(|model| model.borrow_mut().clock_ns += 350_000);
            Ok(())
        }
        fn disable(&mut self) -> Result<(), RequestError> { Ok(()) }
    }

    // MI_USER_INTERRUPT can arrive before the context save reaches the CSB.
    // Model a batch longer than the poll budget, followed by either a short
    // or a long save. Only the first of the seven jobs delays its CSB entry.
    for (polls, delayed) in [(0, 0), (12, 0), (160, 1), (450, 0)] {
        let long = polls == 450;
        let (mut hw, owner, topology) = Render::setup(if long { Fault::LongShader } else { Fault::None });
        hw.hardware.0.borrow_mut().local_clock = true;
        let queue = rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap();
        let before = hw.hardware.0.borrow().sleeps;
        hw.hardware.0.borrow_mut().poll_delay = polls;
        hw.hardware.0.borrow_mut().regs.insert(0x2238, 1);
        let counters = rcs::Counters::default();
        let mut irq = Interrupt;
        let mode = rcs::Probe::Interrupt(&mut irq);
        rcs::with_device(&mut hw, queue, 0, mode, 2 * PAGE, &counters, |_| Ok(())).unwrap();
        let timing = counters.timing.get();
        assert_eq!(counters.activity.get().interrupts, 7);
        assert_eq!((timing.samples, timing.delayed), (7, delayed), "polls={polls}");
        assert!(timing.total_ns >= 7 * 350_000);
        assert_eq!(timing.total_ns >= 300_000_000, long);
        assert_eq!(hw.hardware.0.borrow().sleeps > before, delayed != 0);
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
        hw.hardware.0.borrow_mut().local_clock = true;
        let mode = rcs::Probe::Interrupt(&mut delivery);
        let queue = rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap();
        let counters = rcs::Counters::default();
        assert_eq!(
            rcs::with_device(&mut hw, queue, 0, mode, 2 * PAGE, &counters, |_| Ok(())),
            expected
        );
        let posts = if matches!(fault, Fault::None | Fault::StaleFence | Fault::StaleOutput) {
            7
        } else {
            1
        };
        let mut actions = vec!["enable"];
        use nanami_uapi::gpu::renderer::QueueFault;
        let stats = counters.activity.get();
        assert_eq!(stats.submitted, posts as u32);
        let timeout = matches!(fault, Fault::NoFence | Fault::StaleFence);
        let lost = matches!(fault, Fault::NoMessage | Fault::WrongSource);
        assert_eq!(stats.completed, stats.submitted - u32::from(timeout));
        assert_eq!(counters.timing.get().samples, stats.completed);
        assert!(stats.interrupt_mode);
        assert_eq!(stats.interrupts, stats.completed - u32::from(lost));
        assert_eq!(stats.fault, if timeout { QueueFault::EngineReset }
            else if lost { QueueFault::InterruptDelivery } else { QueueFault::None });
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

#[test]
fn automatic_completion_negotiates_before_post_and_never_replays_on_error() {
    use nanami_uapi::intel_graphics::{render_probe, RenderProbe::*};
    assert_eq!(render_probe(None), None);
    assert_eq!(render_probe(Some("0")), None);
    assert_eq!(render_probe(Some("1")), Some(Poll));
    assert_eq!(render_probe(Some("msi")), Some(RequireMsi));
    assert_eq!(render_probe(Some("auto")), Some(PreferMsi));
    for (fault, required, result, posts, interrupts) in [
        (Fault::None, false, Ok(()), 7, 7),
        (Fault::NoMsi, false, Ok(()), 7, 0),
        (Fault::NoMsi, true, Err(RequestError::Unsupported), 0, 0),
        (Fault::SetupError, false, Err(RequestError::Protocol), 0, 0),
        (Fault::WrongSource, false, Err(RequestError::Protocol), 1, 0),
        (Fault::NoMessage, false, Err(RequestError::Transport), 1, 0),
    ] {
        let (mut hw, owner, topology) = Render::setup(fault);
        let mut delivery = Delivery { fault, actions: Vec::new() };
        let queue = rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap();
        let counters = rcs::Counters::default();
        let mode = if required { rcs::Probe::Interrupt(&mut delivery) } else { rcs::Probe::Auto(&mut delivery) };
        assert_eq!(rcs::with_device(&mut hw, queue, 0, mode, 2 * PAGE, &counters, |_| Ok(())), result);
        assert_eq!(hw.port.len(), posts * 4);
        assert_eq!(counters.activity.get().interrupts, interrupts);
        if result.is_ok() {
            assert_eq!(counters.activity.get().interrupt_mode, interrupts > 0);
            assert_eq!(counters.activity.get().completed, posts as u32);
        }
        if matches!(fault, Fault::NoMsi | Fault::SetupError) {
            assert_eq!(delivery.actions, ["enable"]);
        }
    }
}

#[test]
fn shared_master_must_not_route_a_firmware_source_to_rcs() {
    for ier in [0x4431c, 0x4432c, 0x4433c, 0x4440c, 0x4441c, 0x4442c, 0x4444c, 0x4446c,
                0x444ec, 0xc400c] {
        let (mut hw, owner, topology) = Render::setup(Fault::None);
        hw.hardware.write(0x45404, 1 << 30);
        hw.hardware.write(ier, 0x104);
        hw.hardware.write(ier - 8, !4);
        let mut delivery = Delivery { fault: Fault::None, actions: Vec::new() };
        let queue = rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap();
        let counters = rcs::Counters::default();
        rcs::with_device(&mut hw, queue, 0, rcs::Probe::Auto(&mut delivery),
                         2 * PAGE, &counters, |_| Ok(())).unwrap();
        assert!(delivery.actions.is_empty());
        assert!(!counters.activity.get().interrupt_mode);
        assert_eq!(counters.activity.get().completed, 7);
        assert_eq!(hw.read(ier), 0x104);
        assert_eq!(hw.read(ier - 8), !4);
        assert_eq!(hw.read(0x44200), 0);
    }
    for (reg, value, required, expected) in [
        (0x4440c, 4, true, Err(RequestError::Unsupported)),
        (0x45504, 2, true, Err(RequestError::Unsupported)),
        (0x44200, 1 << 31, false, Err(RequestError::Unsupported)),
        (0x44308, 1, false, Err(RequestError::Unsupported)),
        (0x4430c, 1 << 16, false, Err(RequestError::Unsupported)),
        (0x45504, 1, false, Ok(())),
    ] {
        let (mut hw, owner, topology) = Render::setup(Fault::None);
        hw.hardware.write(reg, value);
        let mut delivery = Delivery { fault: Fault::None, actions: Vec::new() };
        let mode = if required { rcs::Probe::Interrupt(&mut delivery) } else { rcs::Probe::Auto(&mut delivery) };
        assert_eq!(rcs::probe(&mut hw, 8192, 0, &topology, &owner, mode), expected);
        assert_eq!(hw.read(reg), value);
        assert!(delivery.actions.is_empty());
        assert_eq!(hw.port.is_empty(), expected.is_err());
    }
}

#[test]
fn masked_or_powered_down_sources_do_not_prevent_msi() {
    for broadwell in [true, false] {
        let (mut hw, owner, topology) = Render::setup(Fault::None);
        hw.hardware.write(0x4440c, 0x200);
        hw.hardware.write(0x44404, 0x200);
        hw.hardware.write(0x4441c, 0x100);
        hw.hardware.write(0x4442c, 0x100);
        let queue = if broadwell {
            hw.broadwell = true;
            hw.hardware.write(0x45504, u32::MAX);
            hw.hardware.write(0x9120, 1 << 25);
            hw.write(0x9424, 1);
            let topology = topology::Topology::read(&hw.hardware, topology::Platform::Broadwell, 1).unwrap();
            let pat = crate::ppgtt::pat(&mut hw, false).unwrap();
            rcs::prepare_awake(
                &mut hw, 8192, 0, &topology, pat, &mut nanami_uapi::gpu::renderer::StartupFailure::Engine,
            ).unwrap()
        } else {
            rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap()
        };
        let mut delivery = Delivery { fault: Fault::None, actions: Vec::new() };
        let counters = rcs::Counters::default();
        rcs::with_device(&mut hw, queue, 0, rcs::Probe::Auto(&mut delivery),
                         2 * PAGE, &counters, |_| Ok(())).unwrap();
        assert!(counters.activity.get().interrupt_mode);
        assert_eq!(counters.activity.get().interrupts, 7);
    }
}

#[test]
fn saved_context_usage_separates_owners_and_rebases_recycled_slots() {
    use execlist::render::{Bank, Policy};
    use nanami_uapi::gpu::renderer::ClientUsage;
    let (_, _, topology) = Render::setup(Fault::None);
    let policy = Policy::new(&topology).unwrap();
    let (_, memory) = request_dma(Bank::bytes(&policy)).unwrap();
    let mut bank = unsafe { Bank::new(policy, memory, PAGE) };
    let mut tables = Box::new(ppgtt::PageTables::new(8).unwrap());
    let boot = Rc::new(());
    let client = Rc::new(());
    let retire = |bank: &mut Bank, stamp: u32| {
        // The hardware owns one saved RING_CTX_TIMESTAMP per LRC.
        let regs = (memory + bank.offset() + PAGE) as *mut u32;
        unsafe { regs.add(0x23).write(stamp) };
        bank.retired();
    };
    let second = topology.timestamp_hz;
    bank.select(&boot, &mut tables).unwrap();
    retire(&mut bank, second);
    retire(&mut bank, second * 3);
    assert_eq!(bank.usage(&client), ClientUsage::default());
    bank.select(&client, &mut tables).unwrap();
    let slot = bank.offset();
    retire(&mut bank, second * 2);
    assert_eq!(bank.usage(&client), ClientUsage { completed: 1, samples: 1, engine_ns: 1_000_000_000 });
    bank.select(&boot, &mut tables).unwrap();
    retire(&mut bank, second * 4);
    assert_eq!(bank.usage(&boot).engine_ns, 4_000_000_000);
    assert_eq!(bank.usage(&client).engine_ns, 1_000_000_000);
    drop(client);
    let next = Rc::new(());
    bank.select(&next, &mut tables).unwrap();
    assert_eq!(bank.offset(), slot);
    assert_eq!(bank.usage(&next), ClientUsage::default());
    retire(&mut bank, second); // stationary
    retire(&mut bank, u32::MAX - 1); // backwards
    retire(&mut bank, second - 2); // wrap
    assert_eq!(bank.usage(&next), ClientUsage { completed: 3, samples: 1, engine_ns: 1_000_000_000 });
    assert_eq!(bank.usage(&boot).samples, 3);
}

#[test]
fn independent_render_images_use_the_boot_snapshot_even_after_reuse() {
    use execlist::render::{Bank, Policy};
    use nanami_uapi::gpu::venus;
    let (_, _, topology) = Render::setup(Fault::None);
    let span = 22 * PAGE;
    let bytes = Bank::bytes(&Policy::new(&topology).unwrap());
    let (_, memory) = request_dma(bytes).unwrap();
    let mut bank = unsafe { Bank::new(Policy::new(&topology).unwrap(), memory, PAGE) };
    let boot = Rc::new(());
    let mut tables = Box::new(ppgtt::PageTables::new(8).unwrap());
    let boot_root = tables.root();
    bank.select(&boot, &mut tables).unwrap();
    assert!(!bank.restore());
    let last = |offset: Word| (memory + offset + span - 4) as *mut u32;
    unsafe { last(bank.offset()).write(0x1234) };
    bank.retired();
    assert!(bank.restore());
    // Even the boot ICD may change its state after the trusted MI job.
    unsafe { last(bank.offset()).write(0x55) };
    let mut active = Vec::new();
    let saved_root = |offset: Word| unsafe {
        let regs = (memory + offset + PAGE) as *const u32;
        ((regs.add(0x31).read() as Word) << 32) | regs.add(0x33).read() as Word
    };
    let mut roots = std::collections::BTreeSet::from([boot_root]);
    for id in 0..venus::NATIVE_CONTEXTS + venus::RENDER_CONTEXTS {
        let client = Rc::new(());
        bank.select(&client, &mut tables).unwrap();
        assert!(bank.selected(&client));
        assert!(roots.insert(tables.root()));
        let offset = bank.offset();
        assert!(offset >= 25 * PAGE && offset + span <= bytes);
        assert_eq!(saved_root(offset), tables.root());
        assert_eq!(unsafe { last(offset).read() }, 0x1234);
        unsafe { last(offset).write(id as u32) };
        bank.retired();
        active.push((id, client, offset));
    }
    let previous_root = tables.root();
    assert!(bank.select(&Rc::new(()), &mut tables).is_err());
    assert_eq!(tables.root(), previous_root);
    for (id, client, offset) in active.iter().rev() {
        bank.select(client, &mut tables).unwrap();
        assert_eq!(bank.offset(), *offset);
        assert_eq!(saved_root(*offset), tables.root());
        assert_eq!(unsafe { last(*offset).read() }, *id as u32);
    }
    let offset = active.remove(1).2;
    let recycled_root = saved_root(offset);
    bank.select(&Rc::new(()), &mut tables).unwrap();
    assert_eq!(bank.offset(), offset);
    assert_eq!(tables.root(), recycled_root);
    assert_eq!(saved_root(offset), recycled_root);
    assert_eq!(unsafe { last(offset).read() }, 0x1234);
    bank.select(&boot, &mut tables).unwrap();
    assert_eq!(tables.root(), boot_root);
    assert_eq!(unsafe { last(bank.offset()).read() }, 0x55);
}

#[test]
fn each_render_owner_resolves_the_same_virtual_address_in_its_own_vm() {
    use execlist::render::{Bank, Policy};
    let (hw, _, topology) = Render::setup(Fault::None);
    let policy = Policy::new(&topology).unwrap();
    let (_, memory) = request_dma(Bank::bytes(&policy)).unwrap();
    let mut bank = unsafe { Bank::new(policy, memory, PAGE) };
    let mut tables = Box::new(ppgtt::PageTables::new(8).unwrap());
    let first = Rc::new(());
    let second = Rc::new(());
    let gpu = 0x1_0000_1000;
    let (a, local_a) = request_dma(PAGE).unwrap();
    let (b, local_b) = request_dma(PAGE).unwrap();
    bank.select(&first, &mut tables).unwrap();
    // No second producer can bootstrap a new context before retirement.
    assert!(bank.select(&second, &mut tables).is_err());
    bank.retired();
    tables.map(gpu, a, PAGE).unwrap();
    let root_a = tables.root();
    bank.select(&second, &mut tables).unwrap();
    assert!(tables.vacant());
    tables.map(gpu, b, PAGE).unwrap();
    let root_b = tables.root();
    assert_ne!(root_a, root_b);
    let committed = hw.hardware.0.borrow().memory.len();
    for _ in 0..64 {
        for (client, root, local) in [(&first, root_a, local_a), (&second, root_b, local_b)] {
            bank.select(client, &mut tables).unwrap();
            assert_eq!(tables.root(), root);
            assert_eq!(hw.hardware.0.borrow().ppgtt(root, gpu), local);
        }
    }
    assert_eq!(hw.hardware.0.borrow().memory.len(), committed);
    drop(first);
    // An orphaned PTE prevents reuse without disturbing the active VM.
    assert!(bank.select(&Rc::new(()), &mut tables).is_err());
    assert!(bank.selected(&second));
    assert_eq!(tables.root(), root_b);
    assert_eq!(hw.hardware.0.borrow().ppgtt(root_b, gpu), local_b);
    drop(second);
    assert!(bank.select(&Rc::new(()), &mut tables).is_err());
}

#[test]
fn context_workarounds_follow_stepping_and_disabled_eus() {
    use execlist::render::{Bank, Policy};
    use nanami_uapi::intel_graphics::Generation::*;
    for (platform, revision, eu_disable, hash) in [
        (Skylake, 1, 1, 3),
        (Skylake, 1, 0x0101, 0),
        (KabyLake, 1, 1, 0),
        (KabyLake, 2, 1, 0),
        (KabyLake, 5, 1, 0),
        (CoffeeLake, 0, 1, 0),
    ] {
        let (mut hw, _, _) = Render::setup(Fault::None);
        hw.hardware.write(0x9134, eu_disable);
        let topology = topology::Topology::read(&hw.hardware, topology::Platform::Gen9(platform), revision).unwrap();
        let bytes = Bank::bytes(&Policy::new(&topology).unwrap());
        let (_, memory) = request_dma(bytes).unwrap();
        let bank = unsafe { Bank::new(Policy::new(&topology).unwrap(), memory, PAGE) };
        let packet = bank.commands(0x1000, 0x2000, 7);
        let ring = packet.words(false);
        let early = platform == KabyLake && revision == 1;
        assert_eq!(ring[8] == 0x20, early);
        if early {
            assert_eq!(&ring[19..25], &[0x7a000004, 0x100000, 0, 0, 0, 0]);
        }
        let value = |address| ring.windows(2).find(|v| v[0] == address).map(|v| v[1]);
        assert_eq!(value(0x7008), (hash > 0).then_some(0x3f0000 | hash));
        assert_eq!(value(0xe100), (platform != Skylake).then_some(0x100010));
        assert_eq!(value(0x7014), Some(if early || platform == Skylake { 0x20002000 } else { 0x21002100 }));
    }
}

#[test]
fn gen9_global_workarounds_follow_stepping_and_fuse_selection() {
    use nanami_uapi::intel_graphics::Generation::*;
    for (part, revision, kill, decompress, credit) in [
        (CoffeeLake, 0, false, true, false),
        (CoffeeLake, 11, false, true, false),
        (Skylake, 6, true, true, false),
        (Skylake, 7, true, false, false),
        (Skylake, 10, true, false, false),
        (KabyLake, 1, true, true, true),
        (KabyLake, 2, true, true, false),
        (KabyLake, 5, true, true, false),
    ] {
        let (mut hw, owner, _) = Render::setup(Fault::None);
        // First enabled pair is slice 1, subslice 2.
        hw.hardware.write(0x9120, (6 << 25) | (3 << 20));
        for (reg, value) in [(0xfdc, 0x81000011), (0x4090, 4), (0x20d4, 16), (0x20e0, 8),
                             (0xb008, 3), (0xb118, 1 << 22 | 8), (0xb11c, 1 << 8 | 32)] {
            hw.hardware.write(reg, value);
        }
        let topology = topology::Topology::read(&hw.hardware, topology::Platform::Gen9(part), revision).unwrap();
        let _queue = rcs::prepare(&mut hw, 8192, 0, &topology, &owner).unwrap();
        assert!(hw.port.is_empty());
        assert_eq!(hw.read(0xfdc), 0x86000011);
        assert_eq!(hw.read(0x4090), 4 | 1 << 25 | u32::from(kill) << 8);
        assert_eq!(hw.read(0x4ddc), 0x88000000);
        assert_eq!(hw.read(0x4ab8), u32::from(credit) << 28);
        assert_eq!(hw.read(0x4ab0), u32::from(decompress) << 18);
        assert_eq!(hw.read(0x20d4), 20);
        assert_eq!(hw.read(0x20e0), 8 | 1 << 14);
        assert_eq!(hw.read(0xb004), 1 << 7);
        assert_eq!(hw.read(0xb008), 2);
        assert_eq!(hw.read(0xb118), 1 << 21 | 8);
        assert_eq!(hw.read(0xb11c), 36);
    }
}

#[test]
fn unreadable_gt_register_aborts_before_elsp_or_mocs() {
    for reg in [0xfdc, 0x4090, 0x4ddc, 0x4ab0, 0xb004, 0xb008, 0xb118, 0xb11c] {
        let (mut hw, owner, topology) = Render::setup(Fault::None);
        hw.hardware.write(reg, u32::MAX);
        assert!(matches!(rcs::prepare(&mut hw, 8192, 0, &topology, &owner),
                         Err(RequestError::Protocol)));
        assert!(hw.port.is_empty());
        assert_eq!(hw.read(0xc800), 0);
    }
}
