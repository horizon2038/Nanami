//! Exercise production modeset and rollback sequences. The register model
//! can validate ordering and lifetime rules, never signal integrity.
use super::*;
use crate::edid::Edid;
use nanami_client::gfx::display::{CONNECTOR_DVI, CONNECTOR_HDMI};
use nanami_uapi::intel_graphics::Generation;
use std::{cell::Cell, collections::BTreeMap};

const OLD: u32 = 0x0100_0000;
const NEW: u32 = 0x0200_0000;
const CFL: Platform = Platform::Gen9(Generation::CoffeeLake);

fn monitor(edit: impl FnOnce(&mut [u8])) -> Edid {
    let mut bytes = [0u8; 128];
    bytes[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
    bytes[18] = 1;
    bytes[19] = 4;
    bytes[20] = 0x80;
    bytes[24] = 2;
    bytes[54..72].copy_from_slice(&[
        2, 0x3a, 0x80, 0x18, 0x71, 0x38, 0x2d, 0x40, 0x58, 0x2c, 0x45, 0, 0, 0, 0, 0, 0, 0x1e,
    ]);
    bytes[72..90].copy_from_slice(&[
        2, 0x3a, 0x80, 0xd0, 0x72, 0x38, 0x2d, 0x40, 0x10, 0x2c, 0x45, 0x80, 0, 0, 0, 0, 0, 0x1e,
    ]);
    edit(&mut bytes);
    bytes[127] = 0u8.wrapping_sub(bytes.iter().fold(0u8, |n, &b| n.wrapping_add(b)));
    Edid::parse(&bytes).unwrap()
}

#[derive(Default)]
struct Device {
    regs: BTreeMap<Word, u32>,
    step: Word,
    port: Word,
    writes: Vec<Word>,
    fault_write: usize,
    lost_post: Cell<bool>,
    frame_races: Cell<u32>,
    sleeping: u32,
    stop_latching: bool,
    bad_rate: bool,
}

impl Registers for Device {
    fn read(&self, reg: Word) -> u32 {
        let value = self.regs.get(&reg).copied().unwrap_or(0);
        if reg == 0x70040 + self.step && self.frame_races.get() > 0 {
            let remaining = self.frame_races.get();
            self.frame_races.set(remaining - 1);
            return value.wrapping_sub(remaining);
        }
        if self.lost_post.replace(false) {
            value ^ 1
        } else {
            value
        }
    }
    fn write(&mut self, reg: Word, mut value: u32) {
        let step = self.step;
        if (TIMINGS + step..TIMINGS + step + 24).contains(&reg) {
            assert_eq!(self.read(TRANS_CONF + step) & (RUNNING | ENABLE), 0);
            assert_eq!(self.read(TRANS_DDI + step) & (ENABLE | (7 << 28)), 0);
            assert_eq!(self.read(self.port) & (IDLE | ENABLE), IDLE);
        }
        if reg == TRANS_CONF + step {
            assert_eq!(value & RUNNING, 0);
            value |= self.read(reg) & RUNNING;
        }
        if reg == self.port {
            assert_eq!(value & IDLE, 0);
            value |= self.read(reg) & IDLE;
        }
        self.regs.insert(reg, value);
        self.writes.push(reg);
        self.lost_post.set(self.fault_write == self.writes.len());
    }
    fn pte(&self, _: Word) -> u64 {
        panic!("unexpected GGTT read")
    }
    fn write_pte(&mut self, _: Word, _: u64) {
        panic!("unexpected GGTT write")
    }
}

impl Device {
    fn tick(&mut self) -> Result<(), RequestError> {
        self.sleeping += 1;
        assert!(self.sleeping < 500);
        let step = self.step;
        let ctl = self.read(self.port) & !IDLE;
        self.regs
            .insert(self.port, if ctl & ENABLE == 0 { ctl | IDLE } else { ctl });
        let conf = self.read(TRANS_CONF + step) & !RUNNING;
        if conf & ENABLE == 0 {
            self.regs.insert(TRANS_CONF + step, conf);
            return Ok(());
        }
        self.regs.insert(TRANS_CONF + step, conf | RUNNING);
        let now = self.read(0x44070).wrapping_add(1000);
        self.regs.insert(0x44070, now);
        let last = self.read(0x70048 + step);
        let period = if self.read(TIMINGS + step) >> 16 == 2639 && !self.bad_rate {
            20_000
        } else {
            16_667
        };
        if now.wrapping_sub(last) >= period {
            self.regs.insert(0x70048 + step, last.wrapping_add(period));
            self.regs
                .insert(0x70040 + step, self.read(0x70040 + step).wrapping_add(1));
            let surface = self.read(PLANE_SURF + step);
            if self.read(PLANE_CTL + step) & ENABLE != 0 && !(self.stop_latching && surface == NEW)
            {
                self.regs.insert(PLANE_LIVE + step, surface);
            }
        }
        Ok(())
    }
}

fn setup(pipe: u8, port: u8, kind: u8) -> (Device, Connector, Mode) {
    let route = Route { pipe, port, kind };
    let connector = Connector {
        route,
        edid: monitor(|_| {}),
        ddc_pin: Some(crate::connector::Pch::Sunrise.pin(port, 0).unwrap()),
        width: 1920,
        height: 1080,
    };
    let step = pipe as Word * PIPE_STEP;
    let mut device = Device {
        step,
        port: port_control(route),
        ..Device::default()
    };
    let id = port as Word;
    let cfg = 0x6c040 + (id - 1) * 8;
    device.regs.extend([
        (0x45400, 0xf000_0003),
        (0x45404, 3 << (2 * (port + 1))),
        (0x42000, 7 << 25),
        (0x41000, ENABLE),
        (0x6c060, 1 << (8 * id)),
        (0x6c05c, (1 | (u32::from(port) << 1)) << (3 * port)),
        (0x6c058, 0x21 << (6 * id)),
        (cfg, ENABLE | (8192 << 9) | 371),
        (cfg + 4, (3 << 8) | (1 << 7) | (1 << 5) | 4),
        (device.port, ENABLE | (9 << 24)),
        (clock(route), (u32::from(port) + 1) << 29),
        (TRANS_CONF + step, ENABLE | RUNNING),
        (
            TRANS_DDI + step,
            ENABLE | (u32::from(port) << 28) | (u32::from(kind == CONNECTOR_DVI) << 24) | (3 << 16),
        ),
        (PLANE_CTL + step, ENABLE | (4 << 24)),
        (PLANE_SURF + step, OLD),
        (PLANE_LIVE + step, OLD),
        (0x70188 + step, 120),
        (0x70190 + step, (1079 << 16) | 1919),
        (0x6001c + step, (1919 << 16) | 1079),
        (0x70040 + step, u32::MAX - 1),
        (0x70048 + step, u32::MAX - 19000),
        (0x44070, u32::MAX - 19000),
    ]);
    for (i, value) in timing_words(connector.edid.timings[0])
        .into_iter()
        .enumerate()
    {
        device.regs.insert(TIMINGS + step + i * 4, value);
    }
    let mut mode = gen9::discover(&device, 1 << 32).unwrap();
    mode.refresh_millihz = 59_999;
    (device, connector, mode)
}

fn plan(device: &Device, output: &Connector, mode: Mode) -> Transition {
    let link = Pipeline::discover(device, mode, output, CFL).unwrap().0;
    let desired = link.alternatives(output, mode).next().unwrap();
    Transition {
        mode,
        link,
        desired,
        old: OLD,
        new: NEW,
    }
}

#[test]
fn all_tmds_routes_round_trip_the_active_mode_and_scanout() {
    for pipe in 0..=2 {
        for port in 1..=3 {
            for kind in [CONNECTOR_DVI, CONNECTOR_HDMI] {
                let (mut dev, output, mut mode) = setup(pipe, port, kind);
                let forward = plan(&dev, &output, mode);
                assert_eq!(refresh(forward.desired), 50_000);
                assert!(dev.writes.is_empty());
                let result = forward.commit(&mut dev, &output, Device::tick);
                assert!(matches!(result, Outcome::Applied(50_000)));
                assert_eq!(dev.read(PLANE_LIVE + dev.step), NEW);
                mode.refresh_millihz = 50_000;
                let link = Link {
                    active: forward.desired,
                    ..forward.link
                };
                let desired = link.alternatives(&output, mode).next().unwrap();
                assert_eq!(desired, link.base);
                let back = Transition {
                    mode,
                    link,
                    desired,
                    old: NEW,
                    new: OLD,
                };
                assert!(matches!(
                    back.commit(&mut dev, &output, Device::tick),
                    Outcome::Applied(59_999)
                ));
                assert_eq!(dev.read(PLANE_LIVE + dev.step), OLD);
            }
        }
    }
}

#[test]
fn video_data_block_only_monitor_has_the_same_reversible_tmds_transition() {
    let (mut dev, mut output, mut mode) = setup(0, 1, CONNECTOR_HDMI);
    let expected = plan(&dev, &output, mode);
    let mut bytes = [0u8; 256];
    bytes[..54].copy_from_slice(&output.edid.bytes[..54]);
    bytes[126] = 1;
    // Two aliases of the active mode, a same-clock alternative, an
    // interlaced VIC and a different-clock alternative.
    bytes[128..138].copy_from_slice(&[2, 3, 10, 0, 0x45, 144, 76, 31, 5, 32]);
    for block in bytes.chunks_exact_mut(128) {
        block[127] = 0u8.wrapping_sub(block[..127].iter().fold(0u8, |n, &b| n.wrapping_add(b)));
    }
    output.edid = Edid::parse(&bytes).unwrap();
    assert_eq!(output.edid.timing_count, 3);
    let forward = plan(&dev, &output, mode);
    assert_eq!(forward.desired, expected.desired);
    assert_eq!(forward.link.alternatives(&output, mode).count(), 1);
    assert!(matches!(
        forward.commit(&mut dev, &output, Device::tick),
        Outcome::Applied(50_000)
    ));
    mode.refresh_millihz = 50_000;
    let link = Link {
        active: forward.desired,
        ..forward.link
    };
    let back = Transition {
        mode,
        link,
        desired: link.alternatives(&output, mode).next().unwrap(),
        old: NEW,
        new: OLD,
    };
    assert!(matches!(
        back.commit(&mut dev, &output, Device::tick),
        Outcome::Applied(59_999)
    ));
    assert_eq!(dev.read(PLANE_LIVE), OLD);
}

#[test]
fn partial_failure_at_every_posting_read_restores_original_front() {
    let (mut dev, output, mode) = setup(1, 2, CONNECTOR_HDMI);
    let forward = plan(&dev, &output, mode);
    assert!(matches!(
        forward.commit(&mut dev, &output, Device::tick),
        Outcome::Applied(_)
    ));
    for index in 1..=dev.writes.len() {
        let (mut test, _, _) = setup(1, 2, CONNECTOR_HDMI);
        test.fault_write = index;
        let result = forward.commit(&mut test, &output, Device::tick);
        assert!(
            matches!(result, Outcome::Unchanged(RequestError::Transport)),
            "write {index}"
        );
        assert!(Pipeline(forward.link).validate(&test, mode, &output, OLD));
    }
}

#[test]
fn lost_progress_or_wrong_frame_period_do_not_release_ambiguous_surfaces() {
    for wrong_rate in [true, false] {
        let (mut dev, output, mode) = setup(0, 3, CONNECTOR_DVI);
        dev.bad_rate = wrong_rate;
        dev.stop_latching = !wrong_rate;
        let forward = plan(&dev, &output, mode);
        assert!(matches!(
            forward.commit(&mut dev, &output, Device::tick),
            Outcome::Unchanged(_)
        ));
        assert!(Pipeline(forward.link).validate(&dev, mode, &output, OLD));
        assert!(matches!(
            forward.commit(&mut dev, &output, |_| Ok(())),
            Outcome::Lost
        ));
    }
}

#[test]
fn stale_state_and_unsupported_routes_are_rejected_before_mmio_writes() {
    for (reg, bit) in [
        (0x45400, 31),
        (0x45404, 4),
        (0x42000, 26),
        (0x6c060, 8),
        (0x6c05c, 16),
        (0x6c058, 10),
        (0x6c040, 0),
        (0x6c044, 3),
        (0x41000, 31),
        (0x68180, 31),
        (0x68280, 31),
        (0x43208, 31),
        (0x64800, 31),
        (0x45504, 0),
        (0x650c0, 2),
        (0x60200, 12),
        (0x70030, 11),
        (0x70030, 5),
        (0x70080, 0),
        (0x700ac, 12),
        (0x70084, 12),
        (0x60028, 1),
        (0x61400, 31),
        (0x46140, 29),
        (0x64100, 7),
        (0x60400, 9),
        (0x60400, 0),
        (0x60400, 17),
        (0x70008, 21),
        (0x70008, 30),
        (PLANE_LIVE, 12),
        (TIMINGS + 4, 0),
        (TIMINGS + 8, 0),
        (0x70280, 31),
    ] {
        let (mut dev, output, mode) = setup(0, 1, CONNECTOR_HDMI);
        let forward = plan(&dev, &output, mode);
        dev.regs.insert(reg, dev.read(reg) ^ (1 << bit));
        assert!(
            Pipeline::discover(&dev, mode, &output, CFL).is_none(),
            "reg {reg:x}"
        );
        assert!(matches!(
            forward.commit(&mut dev, &output, Device::tick),
            Outcome::Unchanged(_)
        ));
        assert!(dev.writes.is_empty());
    }
}

#[test]
fn only_unambiguous_digital_two_dimensional_descriptors_qualify() {
    let (dev, mut output, mode) = setup(0, 1, CONNECTOR_HDMI);
    assert!(Pipeline::discover(&dev, mode, &output, Platform::Broadwell).is_none());
    for (byte, bit) in [
        (20, 7),
        (72, 0),
        (76, 1),
        (87, 0),
        (88, 0),
        (89, 0),
        (89, 1),
        (89, 5),
        (89, 7),
    ] {
        output.edid = monitor(|b| b[byte] ^= 1 << bit);
        assert!(
            Pipeline::discover(&dev, mode, &output, CFL).is_none(),
            "byte {byte} bit {bit}"
        );
    }
    output.edid = monitor(|b| {
        b.copy_within(72..90, 90);
        b[98] += 1;
    });
    assert!(Pipeline::discover(&dev, mode, &output, CFL).is_none());
    output.edid = monitor(|b| {
        b.copy_within(54..72, 90);
        b[98] += 1;
    });
    assert!(Pipeline::discover(&dev, mode, &output, CFL).is_none());
}

#[test]
fn one_vblank_edge_can_be_resampled_but_repeated_races_invalidate_the_period() {
    for races in 0..=2 {
        let (mut dev, _, mode) = setup(1, 2, CONNECTOR_HDMI);
        dev.frame_races.set(races);
        let start = gen9::Vblank::read(&dev, mode);
        assert_eq!(start.count, dev.read(0x70040 + dev.step));
        for _ in 0..20 {
            dev.tick().unwrap();
        }
        let end = gen9::Vblank::read(&dev, mode);
        assert_eq!(end.refresh_since(&start), (races < 2).then_some(59_999));
    }
}
