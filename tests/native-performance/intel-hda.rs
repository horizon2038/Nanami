//! Controller and codec tests. The same implementation runs against MMIO
//! in the server and recorded register/verb exchanges on the host.
#![allow(dead_code)]
extern crate self as nanami_audio;
extern crate self as nanami_client;
#[path = "../../nanami/servers/libs/nanami-audio/src/device.rs"]
mod backend;
pub use backend::PlaybackDevice;
pub use nanami_uapi::{audio, RequestError, Word};
#[path = "../../nanami/servers/core-services/intel-hd-audio-server/src/codec.rs"]
mod codec;
#[path = "../../nanami/servers/core-services/intel-hd-audio-server/src/controller.rs"]
mod controller;
#[path = "../../nanami/servers/core-services/intel-hd-audio-server/src/stream.rs"]
mod stream;

use std::collections::BTreeMap;
#[derive(Default)]
struct Link {
    data: BTreeMap<(u8, u8, u32), u32>,
    log: Vec<(u8, u8, u32)>,
}
impl codec::Link for Link {
    fn command(&mut self, address: u8, node: u8, verb: u32) -> Result<u32, RequestError> {
        self.log.push((address, node, verb));
        assert!(self.log.len() < 512);
        Ok(*self.data.get(&(address, node, verb)).unwrap_or(&0))
    }
    fn settle(&mut self) -> Result<(), RequestError> {
        Ok(())
    }
}
impl Link {
    fn set(&mut self, node: u8, id: u32, value: u32) {
        self.data.insert((2, node, 0xf0000 | id), value);
    }
    fn base() -> Self {
        let mut l = Self::default();
        l.set(0, 0, 0x1af40012);
        l.set(0, 4, 0x10001);
        l.set(1, 5, 1);
        l.set(1, 4, 0x20008);
        l.set(2, 9, 0x1d);
        l.set(2, 10, (1 << 6) | (1 << 17));
        l.set(2, 11, 1);
        l.set(2, 18, 0x8000201f);
        l.set(3, 9, 0x400101);
        l.set(3, 12, 0x10);
        l.set(3, 14, 1);
        l.set(3, 0x200, 2);
        l
    }
}

#[test]
fn intel_pcm_interface_is_distinct_from_dsp_and_ac97() {
    assert!(nanami_uapi::pci::is_intel_hda(0x8086, 0x040300));
    assert!(!nanami_uapi::pci::is_intel_hda(0x8086, 0x040380));
    assert!(!nanami_uapi::pci::is_intel_hda(0x8086, 0x040100));
    assert!(!nanami_uapi::pci::is_intel_hda(0x10de, 0x040300));
}

#[test]
fn direct_output_uses_the_reported_codec_pin_and_amplifier_offset() {
    let mut l = Link::base();
    let out = codec::configure(&mut l, 5).unwrap();
    assert_eq!((out.address, out.pin, out.dac), (2, 3, 2));
    assert!(l.log.contains(&(2, 3, 0x70740)));
    assert!(l.log.contains(&(2, 2, 0x70610)));
    assert!(l.log.contains(&(2, 2, 0x20011)));
    assert!(l.log.contains(&(2, 2, 0x3b01f)));
    assert!(!l.log.iter().any(|&(a, _, _)| a == 1));
}

#[test]
fn selector_range_and_mixer_cycle_choose_only_the_analog_dac() {
    let mut l = Link::base();
    l.set(3, 12, 0x10018);
    l.set(3, 0xc00, 1);
    l.set(3, 14, 0x82);
    l.set(3, 0x200, 0x80060004); // long range, sources 4,5,6
    l.set(4, 9, 0x201); // digital
    l.set(5, 9, 0x100001); // input
    l.set(6, 9, 0x200503); // mixer with power and input amp
    l.set(6, 14, 3);
    l.set(6, 0x200, 0x020306); // self, pin, DAC
    l.set(1, 13, 0x8000100e);
    assert_eq!(codec::configure(&mut l, 4).unwrap().dac, 2);
    assert!(l.log.contains(&(2, 3, 0x70102)));
    assert!(l.log.contains(&(2, 6, 0x3720e)));
    assert!(l.log.contains(&(2, 6, 0x70500)));
    assert!(l.log.contains(&(2, 3, 0x70c03)));
    assert!(l.log.contains(&(2, 3, 0x707c0)));
    assert!(!l
        .log
        .iter()
        .any(|&(a, n, v)| a == 2 && (n == 4 || n == 5) && v < 0xf0000));
}

#[test]
fn invalid_or_unsupported_paths_do_not_program_any_output() {
    for (node, param, value) in [
        (0, 4, 0x7f0002),
        (1, 4, 0xfe0020),
        (2, 10, 1 << 6),
        (2, 11, 0),
        (3, 9, 0x400301),
        (3, 12, 0),
        (3, 0x1c00, 1 << 30),
        (3, 0x200, 3),
        (3, 0x200, 0x82),
    ] {
        let mut l = Link::base();
        l.set(node, param, value);
        assert!(codec::configure(&mut l, 4).is_err());
        assert!(l.log.iter().all(|&(_, _, v)| v >= 0xf0000));
    }
}

use codec::Link as _;
use controller::{Controller, Registers};
use std::{cell::RefCell, rc::Rc};

const OUTPUT: usize = 0xc0; // two input stream descriptors
#[derive(Clone)]
struct Bank(Rc<RefCell<Vec<u8>>>);
impl Bank {
    fn card() -> Self {
        let mut b = Self(Rc::new(RefCell::new(vec![0; controller::MMIO_BYTES])));
        b.write16(0, 0x1201);
        b.write16(0xe, 4);
        b
    }
    fn tick(&mut self, played: usize) {
        self.write32(OUTPUT + 4, ((played % stream::FRAMES) * 4) as u32);
        self.write32(0x30, (played * 500) as u32);
    }
}
impl Registers for Bank {
    fn read16(&self, o: usize) -> u16 {
        u16::from_le_bytes(self.0.borrow()[o..o + 2].try_into().unwrap())
    }
    fn read32(&self, o: usize) -> u32 {
        u32::from_le_bytes(self.0.borrow()[o..o + 4].try_into().unwrap())
    }
    fn write8(&mut self, o: usize, v: u8) {
        if o == OUTPUT + 3 {
            self.0.borrow_mut()[o] &= !v;
        } else {
            self.0.borrow_mut()[o] = v;
        }
    }
    fn write16(&mut self, o: usize, v: u16) {
        let value = if o == 0x68 {
            if v == 1 {
                self.write32(0x64, 0x80862801);
                2
            } else {
                0
            }
        } else {
            v
        };
        self.0.borrow_mut()[o..o + 2].copy_from_slice(&value.to_le_bytes());
    }
    fn write32(&mut self, o: usize, v: u32) {
        self.0.borrow_mut()[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn delay_ms(&mut self, _: usize) -> Result<(), RequestError> {
        Ok(())
    }
}

#[test]
fn resets_without_starting_dma_and_times_out_on_a_busy_verb_interface() {
    let mut bank = Bank::card();
    let (mut device, mask) = Controller::reset(bank.clone()).unwrap();
    assert_eq!(mask, 4);
    assert_eq!(device.command(2, 3, 0xf0000), Ok(0x80862801));
    assert_eq!(bank.read32(0x60), 0x203f0000);
    assert_eq!(bank.read16(0x68), 0);
    bank.write8(0x68, 1);
    assert_eq!(device.command(0, 1, 0xf0004), Err(RequestError::Protocol));
    assert_eq!(bank.read32(OUTPUT) & 2, 0);
    bank.write16(0, 0x1200);
    let (mut narrow, _) = Controller::reset(bank).unwrap();
    assert!(narrow.validate_dma(0xffff_f000, 8192).is_err());
    assert!(narrow.validate_dma(0xffff_f000, 4096).is_ok());
    assert!(narrow.prepare(1, 16, 32768).is_err());
    assert!(narrow.prepare(4096, 1, 4096).is_err());
    assert!(narrow.prepare(4096, 16, 1).is_err());
}
#[repr(align(4096))]
struct Dma([u32; stream::DMA_BYTES / 4]);

fn device(bank: &Bank, dma: &mut Dma) -> stream::Stream<Bank> {
    let (driver, _) = Controller::reset(bank.clone()).unwrap();
    let mut stream = unsafe {
        stream::Stream::new(
            driver,
            dma.0.as_mut_ptr() as usize,
            0x1_1234_0000,
            0x10ec_0295,
        )
        .unwrap()
    };
    stream.prepare(stream::PCM).unwrap();
    stream
}

#[test]
fn poll_timer_follows_remaining_audio_and_still_checks_every_request() {
    let mut bank = Bank::card();
    let mut dma = Dma([0; stream::DMA_BYTES / 4]);
    let mut playback = device(&bank, &mut dma);
    let samples = [7u32; stream::CAPACITY];
    let data = samples.as_ptr() as usize;
    assert_eq!(playback.poll_interval_ms(), None);
    assert_eq!(
        unsafe { playback.write(data, samples.len()) },
        Ok(samples.len())
    );
    assert_eq!(playback.poll_interval_ms(), None);
    playback.start().unwrap();
    assert_eq!(playback.poll_interval_ms(), Some(32));
    // A position request can arrive before the original timer fires.
    bank.tick(480);
    playback.advance(0).unwrap();
    assert_eq!(playback.status(), (480, audio::PLAYING));
    assert_eq!(playback.poll_interval_ms(), Some(32));

    bank.tick(samples.len() - 501);
    playback.advance(0).unwrap();
    assert_eq!(playback.poll_interval_ms(), Some(10));
    bank.tick(samples.len() - 48);
    playback.advance(0).unwrap();
    assert_eq!(playback.poll_interval_ms(), Some(4));
    assert_eq!(unsafe { playback.write(data, 1440) }, Ok(1440));
    assert_eq!(playback.poll_interval_ms(), Some(31));
    playback.drain().unwrap();
    bank.tick(samples.len() + 1440);
    playback.advance(0).unwrap();
    assert_eq!(playback.status(), (samples.len() + 1440, audio::STOPPED));
    assert_eq!(playback.poll_interval_ms(), None);
}

#[test]
fn descriptors_stay_outside_the_data_ring_and_silence_follows_the_drain() {
    let mut bank = Bank::card();
    let mut dma = Dma([u32::MAX; stream::DMA_BYTES / 4]);
    let mut playback = device(&bank, &mut dma);
    assert_eq!(bank.read32(OUTPUT + 0x18), 0x12340000);
    assert_eq!(bank.read32(OUTPUT + 0x1c), 1);
    assert_eq!(bank.read16(OUTPUT + 0x12), 0x11);
    assert_eq!(bank.read32(OUTPUT + 8) as usize, stream::DATA_BYTES);
    assert_eq!(bank.read16(OUTPUT + 0xc) as usize, stream::ENTRIES - 1);
    for i in 0..stream::ENTRIES {
        assert_eq!(
            &dma.0[4 * i..4 * i + 4],
            &[0x12341000 + 4096 * i as u32, 1, 4096, 0]
        );
    }
    assert!(dma.0[1024..].iter().all(|&x| x == 0));
    let frames = [0x23450123u32; stream::CAPACITY];
    let data = frames.as_ptr() as usize;
    assert!(playback.start().is_err());
    assert!(unsafe { playback.write(data, frames.len() + 1) }.is_err());
    assert_eq!(
        unsafe { playback.write(data, frames.len()) },
        Ok(frames.len())
    );
    assert_eq!(unsafe { playback.write(data, 1) }, Ok(0));
    playback.start().unwrap();
    assert_eq!(bank.read32(OUTPUT) & 2, 2);
    // A writer that keeps half the ring queued may cross any DMA wrap.
    for n in 1..=70 {
        bank.tick(n * 617);
        playback.advance(0).unwrap();
        assert_eq!(playback.status(), (n * 617, audio::PLAYING));
        assert_eq!(unsafe { playback.write(data, 700) }, Ok(617));
        let first = 1024 + (n * 617 - 1) % stream::FRAMES;
        assert_eq!(dma.0[first], 0);
        assert_eq!(dma.0[1024 + n * 617 % stream::FRAMES], frames[0]);
    }
    playback.drain().unwrap();
    assert!(unsafe { playback.write(data, 1) }.is_err());
    let end = 70 * 617 + frames.len();
    bank.tick(end - 1);
    playback.advance(0).unwrap();
    assert_eq!(playback.status(), (end - 1, audio::DRAINING));
    bank.tick(end + 32);
    playback.advance(0).unwrap();
    assert_eq!(playback.status(), (end, audio::STOPPED));
    assert_eq!(bank.read32(OUTPUT) & 2, 0);
    playback.prepare(stream::PCM).unwrap();
    assert!(dma.0[1024..].iter().all(|&x| x == 0));
}

#[test]
fn emulated_codec_drains_its_fifo_without_reporting_silence_as_played() {
    let mut bank = Bank::card();
    let mut dma = Dma([0; stream::DMA_BYTES / 4]);
    let (controller, _) = Controller::reset(bank.clone()).unwrap();
    let mut playback = unsafe {
        stream::Stream::new(
            controller,
            dma.0.as_mut_ptr() as usize,
            0x100_0000,
            0x1af4_0012,
        )
        .unwrap()
    };
    let samples = [31u32; 129];
    for drain in [true, false] {
        bank.tick(0);
        playback.prepare(stream::PCM).unwrap();
        assert_eq!(
            unsafe { playback.write(samples.as_ptr() as usize, samples.len()) },
            Ok(129)
        );
        if !drain {
            playback.start().unwrap();
            bank.tick(132);
            playback.advance(0).unwrap();
            assert_eq!(playback.status(), (129, audio::XRUN));
            continue;
        }
        playback.drain().unwrap();
        // Include FIFO drain silence in the timer budget only.
        assert_eq!(playback.poll_interval_ms(), Some(32));
        for pos in [122, 132, 257, 129 + 2047] {
            bank.tick(pos);
            playback.advance(0).unwrap();
            assert_eq!(playback.status(), (pos.min(129), audio::DRAINING));
            assert_ne!(bank.read32(OUTPUT) & 2, 0);
            playback.drain().unwrap();
        }
        assert_eq!(playback.poll_interval_ms(), Some(4));
        assert!(dma.0[1024..].iter().all(|&x| x == 0));
        bank.tick(129 + 2048);
        playback.advance(0).unwrap();
        assert_eq!(playback.status(), (129, audio::STOPPED));
        assert_eq!(bank.read32(OUTPUT) & 2, 0);
    }
}

#[test]
fn underrun_is_recoverable_and_dma_faults_are_not_progress() {
    let mut bank = Bank::card();
    let mut dma = Dma([0; stream::DMA_BYTES / 4]);
    let mut playback = device(&bank, &mut dma);
    let samples = [3u32; 256];
    for elapsed in [300, stream::FRAMES + 1] {
        bank.tick(0);
        playback.prepare(stream::PCM).unwrap();
        assert_eq!(
            unsafe { playback.write(samples.as_ptr() as usize, samples.len()) },
            Ok(256)
        );
        playback.start().unwrap();
        bank.tick(elapsed);
        playback.advance(0).unwrap();
        assert_eq!(playback.status(), (256, audio::XRUN));
        assert_eq!(
            unsafe { playback.write(samples.as_ptr() as usize, 10) },
            Err(RequestError::Status(audio::UNDERRUN))
        );
    }
    playback.prepare(stream::PCM).unwrap();
    unsafe {
        playback.write(samples.as_ptr() as usize, 1).unwrap();
    }
    playback.drain().unwrap();
    bank.write32(OUTPUT + 4, (stream::DATA_BYTES + 8) as u32);
    assert!(playback.advance(0).is_err());
    bank.tick(0);
    bank.write32(OUTPUT, 0x18000002);
    assert!(playback.advance(0).is_err());
    playback.stop().unwrap();
}
