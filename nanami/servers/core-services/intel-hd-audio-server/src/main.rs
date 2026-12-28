#![no_std]
#![no_main]

use nanami_audio::PlaybackDevice;
mod codec;
mod controller;
mod stream;

use controller::{Controller, Registers, MMIO_BYTES};
use nanami_client::{pci, registry, timer};
use nanami_runtime::{RequestError, Word};

const PCI_SLOT: Word = 16;
const TIMER_SLOT: Word = 17;

struct Mmio {
    base: usize,
    timer: Word,
}

impl Mmio {
    fn address<T>(&self, offset: usize) -> *mut T {
        assert!(
            offset <= MMIO_BYTES - core::mem::size_of::<T>()
                && offset % core::mem::align_of::<T>() == 0
        );
        (self.base + offset) as *mut T
    }
}
impl Registers for Mmio {
    fn read16(&self, offset: usize) -> u16 {
        unsafe { core::ptr::read_volatile(self.address(offset)) }
    }
    fn read32(&self, offset: usize) -> u32 {
        unsafe { core::ptr::read_volatile(self.address(offset)) }
    }
    fn write8(&mut self, offset: usize, value: u8) {
        unsafe {
            core::ptr::write_volatile(self.address(offset), value);
        }
    }
    fn write16(&mut self, offset: usize, value: u16) {
        unsafe {
            core::ptr::write_volatile(self.address(offset), value);
        }
    }
    fn write32(&mut self, offset: usize, value: u32) {
        unsafe {
            core::ptr::write_volatile(self.address(offset), value);
        }
    }
    fn delay_ms(&mut self, ms: usize) -> Result<(), RequestError> {
        timer::timer_service_sleep_milliseconds(self.timer, ms)
    }
}

fn retain_dma() -> ! {
    // A stopped or unresponsive controller can still hold a physical
    // address. Do not let process teardown recycle its pinned pages.
    let notify =
        nanami_runtime::ipc::process_slot_descriptor(nanami_runtime::PROCESS_SLOT_NOTIFICATION);
    loop {
        let _ = nanami_runtime::ipc::notification_wait(notify);
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    nanami_runtime::println!("[intel-hda] panic: {}; retaining DMA", info);
    retain_dma()
}

fn probe(
    port: Word,
    timer: Word,
    device: pci::Device,
) -> Result<(Controller<Mmio>, u32), RequestError> {
    let address = device.address;
    pci::power_up(port, address, |ms| {
        timer::timer_service_sleep_milliseconds(timer, ms)
    })?;
    let bar = pci::probe_bar(port, address, 0)?;
    if bar.io || bar.bytes < MMIO_BYTES {
        return Err(RequestError::Unsupported);
    }
    pci::disable_message_interrupts(port, address)?;
    let command = pci::read(port, address, 4, 2)?;
    // Memory decode, INTx masked, no bus mastering until after CRST
    // has stopped the firmware's streams, position buffer and verb rings.
    pci::write(port, address, 4, 2, (command | 2 | (1 << 10)) & !4)?;
    let (_, base) = nanami_runtime::request_mmio(bar.physical, MMIO_BYTES)?;
    let (mut controller, present) = Controller::reset(Mmio { base, timer })?;
    let output = codec::configure(&mut controller, present)?;
    nanami_runtime::println!(
        "[intel-hda] PCI {:06x} codec={:08x} address={} pin={} dac={}",
        address.packed(),
        output.vendor,
        output.address,
        output.pin,
        output.dac
    );
    Ok((controller, output.vendor))
}

fn run(
    port: Word,
    timer: Word,
    device: pci::Device,
    controller: Controller<Mmio>,
    codec_id: u32,
) -> Result<(), RequestError> {
    let (physical, local) = nanami_runtime::request_dma(stream::DMA_BYTES)?;
    let mut stream = unsafe { stream::Stream::new(controller, local, physical, codec_id)? };
    stream.prepare(stream::PCM)?;
    stream.stop()?;
    let command = pci::read(port, device.address, 4, 2)?;
    pci::write(port, device.address, 4, 2, command | 6 | (1 << 10))?;
    nanami_audio::serve(timer, stream)
}

fn nanami_main() -> nanami_runtime::NanamiResult {
    nanami_runtime::ipc::init_ipc_tls()?;
    registry::connect_boot_service("timer-service", TIMER_SLOT)?;
    let timer = nanami_runtime::ipc::process_slot_descriptor(TIMER_SLOT);
    let port = pci::connect(PCI_SLOT)?;
    let mut index = 0;
    while let Some(device) = pci::enumerate(port, index)? {
        index += 1;
        if !pci::is_intel_hda(device.vendor_id, device.class) {
            continue;
        }
        match probe(port, timer, device) {
            Ok((controller, codec_id)) => {
                if let Err(e) = run(port, timer, device, controller, codec_id) {
                    nanami_runtime::println!("[intel-hda] stopped: {}; retaining DMA", e);
                }
                retain_dma();
            }
            Err(e) => nanami_runtime::println!(
                "[intel-hda] PCI {:06x} not selected: {}",
                device.address.packed(),
                e
            ),
        }
    }
    nanami_runtime::println!("[intel-hda] no supported analog PCM output");
    Ok(())
}
nanami_runtime::nanami_entry!(nanami_main);
