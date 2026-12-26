//! The production Gen9 register logic and scanout with an in-memory MMIO model.
//! This checks software sequencing, not electrical/display hardware behavior.
#![allow(dead_code)]
extern crate alloc;
extern crate self as nanami_client;
extern crate self as nanami_gpu;
extern crate self as nanami_runtime;
use std::cell::RefCell;
pub type Word = usize;
pub type CapabilityDescriptor = Word;
pub const OS_RESPONSE_OK: Word = 0;
pub const OS_RESPONSE_PERMISSION_DENIED: Word = 2;
#[path = "../../nanami/servers/libs/nanami-gpu/src/lib.rs"]
mod gpu_provider;
pub use gpu_provider::{cpu_copy, cpu_fill, transaction, Allocation, Backend, Buffer, Display, Layout, Rect};
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/gpu.rs"]
mod adapter;
#[path = "gpu/direct.rs"]
mod direct;

struct Shared {
    owner: Word,
}

pub fn request_process_alive(_: Word) -> Result<bool, RequestError> {
    Ok(true)
}
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/blt.rs"]
mod blt;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/exec.rs"]
mod exec;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/execlist.rs"]
mod execlist;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/ppgtt.rs"]
mod ppgtt;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/rcs.rs"]
mod rcs;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/softpin.rs"]
mod softpin;
use nanami_uapi::gfx::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestError {
    InvalidArgument,
    Unsupported,
    Protocol,
    Transport,
    Status(Word),
}
impl std::fmt::Display for RequestError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "{self:?}")
    }
}
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/connector.rs"]
mod connector;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/ddc.rs"]
mod ddc;
#[path = "../../nanami/servers/libs/nanami-client/src/gfx/display.rs"]
mod display_client;
#[path = "intel-graphics/display-tests.rs"]
mod display_tests;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/edid.rs"]
mod edid;
pub mod gfx {
    pub use nanami_uapi::gfx::*;
}
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/vbt.rs"]
mod vbt;
#[macro_export]
macro_rules! println { ($($arg:tt)*) => {{ let _ = format_args!($($arg)*); }}; }
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/gen9.rs"]
mod gen9;
#[path = "../../nanami/servers/uapi/src/intel_graphics.rs"]
mod generations;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/handoff.rs"]
mod handoff;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/hardware.rs"]
mod hardware;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/pci_layout.rs"]
mod pci_layout;
#[path = "../../nanami/servers/uapi/src/pci.rs"]
pub mod pci_uapi;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/profile.rs"]
mod profile;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/topology.rs"]
mod topology;
use gen9::{Rect as LegacyRect, Registers};

fn call_port(
    port: Word,
    code: Word,
    a: Word,
    b: Word,
    c: Word,
    d: Word,
    words: Word,
) -> Result<(Word, Word, Word), RequestError> {
    display_tests::call_port([port, code, a, b, c, d, words])
}

const MMIO_BASE: Word = 0x8000_0000;
const APERTURE_BASE: Word = 0x9000_0000;
const DMA_BASE: Word = 0x500000;
const FRAME_BYTES: Word = 4096;
const STRIDE: Word = 128;
const WIDTH: Word = 24; // Deliberately padded rows.
const HEIGHT: Word = 16;
const CONTROL: Word = 0x70180;
const SURFACE: Word = 0x7019c;
const LIVE: Word = 0x701ac;
const FRAME: Word = 0x70040;

struct Model {
    clock_ns: Word,
    clock_reads: Word,
    mmio: Vec<u32>,
    table: Vec<u64>,
    original: Vec<u8>,
    dma: Vec<u8>,
    planes: Vec<Option<Vec<u8>>>,
    sleeps: Vec<Word>,
    private_sleeps: Vec<Word>,
    flushed: Vec<(Word, Word)>,
    running: bool,
    latch: bool,
    timer_error: bool,
    gt_handshake: bool,
    resets: Vec<u32>,
    stuck_reset: u32,
    stuck_ready: bool,
    fail_engine_dma: bool,
}
impl Default for Model {
    fn default() -> Self {
        let mut mmio = vec![0; 2 * 1024 * 1024 / 4];
        mmio[CONTROL / 4] = (1 << 31) | (4 << 24);
        mmio[0x70188 / 4] = (STRIDE / 64) as u32;
        mmio[0x70190 / 4] = ((HEIGHT - 1) << 16 | (WIDTH - 1)) as u32;
        mmio[0x6001c / 4] = ((WIDTH - 1) << 16 | (HEIGHT - 1)) as u32;
        let mut table = vec![0; 2 * 1024 * 1024 / 8];
        table[0] = 0x100001; // Firmware scanout; must never be overwritten.
        Self {
            clock_ns: 0,
            clock_reads: 0,
            mmio,
            table,
            original: vec![0x35; FRAME_BYTES],
            dma: Vec::new(),
            planes: Vec::new(),
            sleeps: Vec::new(),
            private_sleeps: Vec::new(),
            flushed: Vec::new(),
            running: true,
            latch: true,
            timer_error: false,
            gt_handshake: false,
            resets: Vec::new(),
            stuck_reset: 0,
            stuck_ready: false,
            fail_engine_dma: false,
        }
    }
}
thread_local! { static MODEL: RefCell<Model> = RefCell::new(Model::default()); }
fn reset() {
    MODEL.with(|model| *model.borrow_mut() = Model::default());
}
pub fn request_mmio(physical: Word, bytes: Word) -> Result<(Word, Word), RequestError> {
    MODEL.with(|model| {
        let mut model = model.borrow_mut();
        let pointer = match physical {
            MMIO_BASE => {
                assert_eq!(bytes, model.mmio.len() * 4);
                model.mmio.as_mut_ptr() as Word
            }
            value if value == MMIO_BASE + 8 * 1024 * 1024 => {
                assert_eq!(bytes, model.table.len() * 8);
                model.table.as_mut_ptr() as Word
            }
            APERTURE_BASE => {
                assert_eq!(bytes, FRAME_BYTES);
                model.original.as_mut_ptr() as Word
            }
            _ => return Err(RequestError::Protocol),
        };
        Ok((physical, pointer))
    })
}
pub fn request_dma(bytes: Word) -> Result<(Word, Word), RequestError> {
    MODEL.with(|model| {
        let mut model = model.borrow_mut();
        if !model.dma.is_empty() && model.fail_engine_dma {
            return Err(RequestError::Transport);
        }
        if !model.dma.is_empty() {
            assert_eq!(bytes, FRAME_BYTES);
            let mut plane = vec![0xa5; bytes];
            let local = plane.as_mut_ptr() as Word;
            let physical = DMA_BASE + (2 + model.planes.len()) * FRAME_BYTES;
            model.planes.push(Some(plane));
            return Ok((physical, local));
        }
        model.dma = vec![0; bytes];
        Ok((DMA_BASE, model.dma.as_mut_ptr() as Word))
    })
}
pub fn request_shared_memory(_: Word, _: Word) -> Result<(Word, Word), RequestError> {
    panic!("unexpected shared buffer allocation");
}
pub fn request_mapping_share(_: Word, address: Word, bytes: Word) -> Result<Word, RequestError> {
    MODEL.with_borrow(|model| {
        let allocation = model.planes.iter().flatten()
            .find(|p| p.as_ptr() as Word == address).unwrap();
        assert_eq!(allocation.len(), bytes);
        assert!(allocation.iter().all(|&b| b == 0));
    });
    Ok(address)
}
pub fn request_mapping_release(address: Word, bytes: Word) -> Result<(), RequestError> {
    MODEL.with_borrow_mut(|model| {
        let slot = model.planes.iter_mut()
            .find(|p| p.as_ref().is_some_and(|p| p.as_ptr() as Word == address)).unwrap();
        assert_eq!(slot.take().unwrap().len(), bytes);
    });
    Ok(())
}
pub mod cache {
    pub fn finish_flush() {}
    pub fn flush_lines(address: usize, bytes: usize) {
        flush(address, bytes);
    }
    pub fn flush_rect(address: usize, stride: usize, rect: nanami_uapi::gpu::Rect) {
        for row in rect.y..rect.y + rect.height {
            flush(address + row * stride + rect.x * 4, rect.width * 4);
        }
    }
    pub fn flush(address: usize, bytes: usize) {
        super::MODEL.with(|model| model.borrow_mut().flushed.push((address, bytes)));
    }
}
pub mod pci {
    pub use crate::pci_uapi::*;
    pub fn enumerate(_: usize, _: usize) -> Result<Option<Device>, crate::RequestError> {
        Ok(None)
    }
    pub fn write(
        _: usize,
        _: Address,
        offset: usize,
        width: usize,
        value: u32,
    ) -> Result<(), crate::RequestError> {
        assert_eq!((offset, width, value), (4, 2, 6));
        Ok(())
    }
    pub fn probe_bar(_: usize, _: Address, _: usize) -> Result<Bar, crate::RequestError> {
        panic!("must not size BARs on an active firmware GPU");
    }
    pub fn read(
        _: usize,
        _: Address,
        offset: usize,
        width: usize,
    ) -> Result<u32, crate::RequestError> {
        match (offset, width) {
            (0, 4) => Ok(0x3e92_8086),
            (8, 4) => Ok(0x0300_0002),
            (4, 2) => Ok(6),
            (0x10, 4) => Ok(super::MMIO_BASE as u32 | 4),
            (0x14 | 0x1c, 4) => Ok(0),
            (0x18, 4) => Ok(super::APERTURE_BASE as u32 | 12),
            (0x50, 2) => super::MODEL
                .with(|model| Ok((model.borrow().table.len() * 8 / (1024 * 1024)).ilog2() << 6)),
            (0x62, 1) => Ok(0), // 128 MiB, no destructive sizing writes.
            _ => panic!("unexpected PCI register {offset:#x}/{width}"),
        }
    }
}
pub mod timer {
    #[derive(Default)]
    pub struct MonotonicReader;
    impl MonotonicReader {
        pub fn new() -> Self {
            Self
        }
        pub fn sample(&mut self, _: usize) -> Result<(usize, usize), crate::RequestError> {
            super::MODEL.with(|model| {
                let mut model = model.borrow_mut();
                model.clock_reads += 1;
                if model.timer_error {
                    return Err(crate::RequestError::Transport);
                }
                model.clock_ns += 1000;
                Ok((model.clock_ns, 1_000_000_000))
            })
        }
        pub fn uses_local_counter(&self) -> bool {
            true
        }
    }
    pub fn timer_service_sleep_milliseconds(
        _: usize,
        milliseconds: usize,
    ) -> Result<(), crate::RequestError> {
        super::MODEL.with(|model| {
            let mut model = model.borrow_mut();
            model.clock_ns += milliseconds * 1_000_000;
            model.sleeps.push(milliseconds);
            if model.timer_error {
                return Err(crate::RequestError::Transport);
            }
            if model.gt_handshake {
                for (request, ack) in [(0xa188, 0x130044), (0xa278, 0xd84), (0xa270, 0xd88)] {
                    model.mmio[ack / 4] = model.mmio[request / 4] & 3;
                }
                let reset = model.mmio[0x941c / 4];
                if reset != 0 && reset != model.stuck_reset {
                    model.resets.push(reset);
                    model.mmio[0x941c / 4] = 0;
                }
                for base in [0x2000, 0x22000, 0x12000, 0x1a000] {
                    if model.mmio[(base + 0xd0) / 4] & 1 != 0 && !model.stuck_ready {
                        model.mmio[(base + 0xd0) / 4] |= 2;
                    }
                    if reset & 1 != 0 {
                        model.mmio[(base + 0x3c) / 4] = 0;
                        model.mmio[(base + 0x9c) / 4] = 1 << 9;
                    }
                }
            }
            if model.running {
                model.mmio[super::FRAME / 4] += 1;
            }
            if milliseconds == 1 && model.latch {
                model.mmio[super::LIVE / 4] = model.mmio[super::SURFACE / 4];
            }
            Ok(())
        })
    }

    pub fn timer_service_sleep_on_notification_milliseconds(
        timer: usize,
        milliseconds: usize,
        slot: usize,
    ) -> Result<(), crate::RequestError> {
        assert_eq!(slot, super::hardware::SLOT_FLIP_NOTIFICATION);
        assert_eq!(milliseconds, 1);
        super::MODEL.with_borrow_mut(|model| model.private_sleeps.push(milliseconds));
        timer_service_sleep_milliseconds(timer, milliseconds)
    }
}
fn device() -> pci::Device {
    pci::Device {
        address: pci::Address::new(0, 2, 0),
        vendor_id: 0x8086,
        device_id: 0x3e92,
        class: 0x030000,
        header: 0,
    }
}
fn scanout() -> hardware::Scanout {
    hardware::Scanout::new(16, device(), 24).unwrap()
}
fn rect(x: Word, y: Word) -> LegacyRect {
    LegacyRect {
        x,
        y,
        width: 1,
        height: 1,
    }
}

#[test]
fn generation_dispatch_does_not_guess_from_the_vendor_alone() {
    use generations::{generation, Generation::*};
    assert_eq!(generation(0x8086, 0x1912, 0x030000), Some(Skylake));
    assert_eq!(generation(0x8086, 0x5912, 0x030000), Some(KabyLake));
    assert_eq!(generation(0x8086, 0x3e92, 0x030000), Some(CoffeeLake));
    assert_eq!(generation(0x8086, 0x3e98, 0x030000), Some(CoffeeLake));
    assert!(handoff::known_inventory(0x3e98));
    assert_eq!(generation(0x8086, 0x1234, 0x030000), None);
    assert_eq!(generation(0x1234, 0x3e92, 0x030000), None);
    assert_eq!(generation(0x8086, 0x3e92, 0x020000), None);
}

#[test]
fn native_setup_preserves_firmware_and_copies_the_inherited_picture() {
    reset();
    let mut display = scanout();
    let mut shared = vec![0u8; display.mode.bytes];
    display.copy_current(shared.as_mut_ptr() as Word).unwrap();
    assert!(shared.iter().all(|byte| *byte == 0x35));
    MODEL.with(|model| {
        let model = model.borrow();
        assert_eq!(
            model.table[..3],
            [
                0x100001,
                DMA_BASE as u64 | 1,
                (DMA_BASE + FRAME_BYTES) as u64 | 1
            ]
        );
        assert_eq!(model.mmio[SURFACE / 4], 0);
        assert_eq!(model.sleeps, [40]);
        assert_eq!(model.mmio[gen9::GGTT_FLUSH_CONTROL / 4], 1);
    });
    display.detach_before_flip();
    MODEL.with(|model| assert_eq!(model.borrow().table[..3], [0x100001, 0, 0]));
}

#[test]
fn alternating_partial_presents_repair_stale_back_buffers_and_preserve_padding() {
    reset();
    let mut display = scanout();
    let mut shared = vec![0x35; display.mode.bytes];
    for (x, y, value) in [(1, 2, 0x11), (5, 4, 0x22), (3, 3, 0x33), (7, 6, 0x44)] {
        let offset = y * STRIDE + x * 4;
        shared[offset..offset + 4].fill(value);
        display
            .present(shared.as_ptr() as Word, rect(x, y))
            .unwrap();
        MODEL.with(|model| {
            let model = model.borrow();
            let surface = model.mmio[LIVE / 4] as Word;
            let back = surface / FRAME_BYTES - 1;
            assert_eq!(
                &model.dma[back * FRAME_BYTES..back * FRAME_BYTES + shared.len()],
                &shared
            );
            assert_eq!(model.table[0], 0x100001);
        });
    }
    MODEL.with_borrow(|model| assert_eq!(model.private_sleeps, [1; 4]));
}

fn cpu_surface(shared: &mut [u8]) -> Buffer {
    Buffer {
        owner: 42,
        id: 1,
        layout: nanami_uapi::gpu::Layout::new(WIDTH, HEIGHT, STRIDE).unwrap(),
        allocation: Allocation {
            local: shared.as_mut_ptr() as Word,
            peer: shared.as_mut_ptr() as Word,
            gpu: 0,
        },
    }
}

#[test]
fn sparse_batches_flip_once_and_repair_only_changed_back_buffer_pixels() {
    reset();
    let mut display = scanout();
    assert_ne!(display.capabilities() & DISPLAY_CAP_GPU_PRESENT_BATCH, 0);
    let mut shared = vec![0x35; display.mode.bytes];
    for (frame, points) in [
        vec![(1, 1), (22, 14), (11, 7)],
        vec![(3, 9), (20, 2)],
        vec![(9, 5)],
    ]
    .iter()
    .enumerate()
    {
        let rects: Vec<_> = points
            .iter()
            .map(|&(x, y)| {
                let offset = y * STRIDE + x * 4;
                shared[offset..offset + 4].fill(frame as u8);
                nanami_uapi::gpu::Rect {
                    x,
                    y,
                    width: 1,
                    height: 1,
                }
            })
            .collect();
        let previous = MODEL.with(|model| {
            let mut model = model.borrow_mut();
            model.flushed.clear();
            model.sleeps.len()
        });
        display
            .present_surface(cpu_surface(&mut shared), &rects)
            .unwrap();
        MODEL.with(|model| {
            let model = model.borrow();
            let back = model.mmio[LIVE / 4] as Word / FRAME_BYTES - 1;
            assert_eq!(
                &model.dma[back * FRAME_BYTES..back * FRAME_BYTES + shared.len()],
                shared
            );
            assert_eq!(model.sleeps.len(), previous + 1);
            assert!(model.flushed.len() <= 2 * nanami_uapi::gpu::MAX_PRESENT_BATCH);
            assert!(model.flushed.iter().all(|&(_, bytes)| bytes == 4));
        });
    }
}

#[test]
fn repeated_damage_copies_once_and_keeps_scanout_out_of_command_submission() {
    reset();
    let mut display = scanout();
    let mut shared = vec![0x35; display.mode.bytes];
    let full = nanami_uapi::gpu::Rect {
        x: 0,
        y: 0,
        width: WIDTH,
        height: HEIGHT,
    };
    for value in 1..=4 {
        for row in 0..HEIGHT {
            shared[row * STRIDE..row * STRIDE + WIDTH * 4].fill(value);
        }
        MODEL.with(|model| model.borrow_mut().flushed.clear());
        let mut buffer = cpu_surface(&mut shared);
        buffer.allocation.gpu = 0x02000000; // A GPU-backed source still uses the CPU presentation policy.
        display.present_surface(buffer, &[full, full]).unwrap();
        MODEL.with(|model| {
            let model = model.borrow();
            assert_eq!(model.flushed.len(), HEIGHT);
            assert!(model.flushed.iter().all(|&(_, bytes)| bytes == WIDTH * 4));
            assert_eq!(model.mmio[0x22230 / 4], 0);
            let back = model.mmio[LIVE / 4] as Word / FRAME_BYTES - 1;
            assert_eq!(
                &model.dma[back * FRAME_BYTES..back * FRAME_BYTES + shared.len()],
                shared
            );
            assert_eq!(model.clock_reads, 0);
        });
    }
}

#[test]
fn driver_profile_separates_transfer_latch_and_actual_sleep_then_freezes() {
    reset();
    let mut display = scanout();
    let shared = vec![0x22; display.mode.bytes];
    assert_eq!(
        display.profile_request(DISPLAY_PROFILE_START).unwrap(),
        (1, 0)
    );
    display
        .present(shared.as_ptr() as Word, rect(1, 1))
        .unwrap();
    assert_eq!(
        display.profile_request(DISPLAY_PROFILE_STOP).unwrap(),
        (1, 1)
    );
    assert_eq!(
        display.profile_request(DISPLAY_PROFILE_TRANSFER).unwrap(),
        (1000, 1000)
    );
    assert_eq!(
        display.profile_request(DISPLAY_PROFILE_SLEEP).unwrap(),
        (1_001_000, 1_001_000)
    );
    assert_eq!(
        display.profile_request(DISPLAY_PROFILE_LATCH).unwrap(),
        (1_003_000, 1_003_000)
    );
    let reads = MODEL.with(|model| model.borrow().clock_reads);
    display
        .present(shared.as_ptr() as Word, rect(2, 2))
        .unwrap();
    MODEL.with(|model| assert_eq!(model.borrow().clock_reads, reads));
    assert_eq!(
        display.profile_request(DISPLAY_PROFILE_STOP).unwrap(),
        (1, 1)
    );
    assert_eq!(
        display.profile_request(Word::MAX),
        Err(RequestError::InvalidArgument)
    );
}

#[test]
fn driver_profile_clock_failure_does_not_report_a_valid_average() {
    reset();
    let mut display = scanout();
    MODEL.with(|model| model.borrow_mut().timer_error = true);
    assert_eq!(
        display.profile_request(DISPLAY_PROFILE_START),
        Err(RequestError::Protocol)
    );
    assert_eq!(
        display.profile_request(DISPLAY_PROFILE_STOP),
        Err(RequestError::Protocol)
    );
    MODEL.with(|model| model.borrow_mut().timer_error = false);
    assert_eq!(
        display.profile_request(DISPLAY_PROFILE_START).unwrap(),
        (1, 0)
    );
    assert_eq!(
        display.profile_request(DISPLAY_PROFILE_STOP).unwrap(),
        (0, 0)
    );
}

#[test]
fn invalid_batch_damage_cannot_write_dma_or_arm_a_flip() {
    reset();
    let mut display = scanout();
    let mut shared = vec![0x77; display.mode.bytes];
    let valid = nanami_uapi::gpu::Rect {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
    };
    let invalid = nanami_uapi::gpu::Rect { x: WIDTH, ..valid };
    let dma = MODEL.with(|model| model.borrow().dma.clone());
    let operations =
        MODEL.with(|model| (model.borrow().flushed.len(), model.borrow().sleeps.len()));
    for rects in [
        vec![],
        vec![valid; nanami_uapi::gpu::MAX_PRESENT_BATCH + 1],
        vec![valid, invalid],
    ] {
        assert_eq!(
            display.present_surface(cpu_surface(&mut shared), &rects),
            Err(RequestError::InvalidArgument)
        );
        MODEL.with(|model| {
            let model = model.borrow();
            assert_eq!(model.dma, dma);
            assert_eq!(model.mmio[SURFACE / 4], 0);
            assert_eq!((model.flushed.len(), model.sleeps.len()), operations);
        });
    }
    display
        .present_surface(cpu_surface(&mut shared), &[valid])
        .unwrap();
}

#[test]
fn written_surface_is_not_proof_of_a_completed_flip() {
    reset();
    let mut display = scanout();
    let shared = vec![0x77; display.mode.bytes];
    MODEL.with(|model| model.borrow_mut().latch = false);
    assert_eq!(
        display.present(shared.as_ptr() as Word, rect(0, 0)),
        Err(RequestError::Transport)
    );
    MODEL.with(|model| {
        let model = model.borrow();
        assert_eq!(model.mmio[SURFACE / 4], FRAME_BYTES as u32);
        assert_eq!(model.mmio[LIVE / 4], 0);
        assert_eq!(model.sleeps.len(), 201);
        assert_ne!(model.table[1], 0); // Timeout must not unmap a possibly active buffer.
    });
    let before = MODEL.with(|model| model.borrow().dma.clone());
    assert_eq!(
        display.present(shared.as_ptr() as Word, rect(1, 1)),
        Err(RequestError::Transport)
    );
    MODEL.with(|model| assert_eq!(model.borrow().dma, before));
}

#[test]
fn timer_failure_poisoning_also_retains_dma() {
    reset();
    let mut display = scanout();
    MODEL.with(|model| model.borrow_mut().timer_error = true);
    let shared = vec![0; display.mode.bytes];
    assert_eq!(
        display.present(shared.as_ptr() as Word, rect(0, 0)),
        Err(RequestError::Transport)
    );
    MODEL.with_borrow(|model| {
        assert_ne!(model.table[1], 0);
        assert_eq!(model.private_sleeps, [1]);
    });
    // An uncertain alarm may still arrive. Closing scanout must prevent a
    // later request from waiting on or reusing that notification.
    MODEL.with_borrow_mut(|model| model.timer_error = false);
    let before = MODEL.with_borrow(|model| model.dma.clone());
    assert_eq!(
        display.present(shared.as_ptr() as Word, rect(1, 1)),
        Err(RequestError::Transport)
    );
    MODEL.with_borrow(|model| {
        assert_eq!(model.private_sleeps, [1]);
        assert_eq!(model.dma, before);
    });
}

#[test]
fn stopped_pipe_fails_before_dma_allocation() {
    reset();
    MODEL.with(|model| model.borrow_mut().running = false);
    assert!(matches!(
        hardware::Scanout::new(16, device(), 24),
        Err(RequestError::Unsupported)
    ));
    MODEL.with(|model| assert!(model.borrow().dma.is_empty()));
}

#[test]
fn filled_ggtt_takeover_requires_ack_and_preserves_pte_contents_on_timeout() {
    reset();
    MODEL.with(|model| model.borrow_mut().table.fill(0x700001));
    assert!(matches!(
        hardware::Scanout::new(16, device(), 24),
        Err(RequestError::Unsupported)
    ));
    MODEL.with(|model| {
        let model = model.borrow();
        assert!(model.table.iter().all(|pte| *pte == 0x700001));
        assert_eq!(model.mmio[SURFACE / 4], 0);
        assert_eq!(model.mmio[0xa188 / 4], 1 << 16); // our forcewake released
        assert!(model.resets.is_empty());
        assert!(model.sleeps.len() < 60);
    });
}

#[test]
fn physical_8mib_filled_ggtt_is_claimed_only_after_gt_reset_and_can_be_restored() {
    reset();
    MODEL.with(|model| {
        let mut model = model.borrow_mut();
        model.table = vec![0x700001; 8 * 1024 * 1024 / 8];
        model.gt_handshake = true;
    });
    let mut display = scanout();
    const ARENA: usize = 0xf6000000 / 4096;
    MODEL.with(|model| {
        let model = model.borrow();
        assert_eq!(model.resets, [32, 32, 1, 1]);
        assert!(model.table[..ARENA].iter().all(|pte| *pte == 0x700001));
        assert_eq!(model.table[ARENA], DMA_BASE as u64 | 1);
        assert_eq!(model.table[ARENA + 1], (DMA_BASE + FRAME_BYTES) as u64 | 1);
        assert_eq!(model.table[ARENA + 2], 0);
        assert_eq!(*model.table.last().unwrap(), 0x700001); // top firmware hole
        assert_eq!(model.mmio[SURFACE / 4], 0); // no display programming by reset
    });
    display.detach_before_flip();
    MODEL.with(|model| assert!(model.borrow().table.iter().all(|pte| *pte == 0x700001)));
}

#[test]
fn vacant_ggtt_also_acquires_gt_ownership_before_initializing_default_all_wb_pat() {
    reset();
    MODEL.with(|model| {
        let mut model = model.borrow_mut();
        model.gt_handshake = true;
        model.fail_engine_dma = true; // stop after PAT setup, before engine allocation
                                      // Match the physical trace: 8 MiB GGTT table, first vacant PTE at
                                      // GPU address 32 MiB, and the documented all-WB PAT default.
        model.table = vec![0; 8 * 1024 * 1024 / 8];
        model.table[..32 * 1024 * 1024 / 4096].fill(0x700001);
        model.mmio[0x40e0 / 4] = 0x03030303;
        model.mmio[0x40e4 / 4] = 0x03030303;
    });
    let mut display = scanout();
    MODEL.with(|model| {
        assert_eq!(
            model.borrow().table[32 * 1024 * 1024 / 4096],
            DMA_BASE as u64 | 1
        )
    });
    let table = MODEL.with(|model| model.borrow().table.clone());
    display.initialize_acceleration(16, device(), None);
    MODEL.with(|model| {
        let model = model.borrow();
        assert_eq!(model.resets, [32, 32, 1, 1, 8, 8]);
        assert_eq!(model.mmio[0x40e0 / 4], 0x03030303);
        assert_eq!(model.mmio[0x40e4 / 4], 0x07030303);
        assert_eq!(model.table, table); // no filled-table arena reclamation
        assert_eq!(model.mmio[SURFACE / 4], 0);
        assert_eq!(model.mmio[0x22230 / 4], 0); // no context submitted on DMA failure
    });
    assert_eq!(display.accelerated(), 0);
    let shared = vec![0x44; display.mode.bytes];
    display
        .present(shared.as_ptr() as Word, rect(0, 0))
        .unwrap();
}

#[test]
fn vacant_ggtt_does_not_change_pat_when_gt_ownership_cannot_be_acquired() {
    reset();
    MODEL.with(|model| {
        let mut model = model.borrow_mut();
        model.mmio[0x40e0 / 4] = 0x03030303;
        model.mmio[0x40e4 / 4] = 0x03030303;
    });
    let mut display = scanout();
    display.initialize_acceleration(16, device(), None);
    MODEL.with(|model| {
        let model = model.borrow();
        assert!(model.resets.is_empty());
        assert_eq!(model.mmio[0x40e4 / 4], 0x03030303);
    });
    assert_eq!(display.accelerated(), 0);
}

#[test]
fn busy_firmware_command_engine_is_not_reset_and_no_pte_is_changed() {
    reset();
    MODEL.with(|model| {
        let mut model = model.borrow_mut();
        model.table.fill(0x700001);
        model.gt_handshake = true;
        model.mmio[0x203c / 4] = 1;
        model.mmio[0x2030 / 4] = 8;
    });
    assert!(hardware::Scanout::new(16, device(), 24).is_err());
    MODEL.with(|model| {
        let model = model.borrow();
        assert!(model.resets.is_empty());
        assert!(model.table.iter().all(|pte| *pte == 0x700001));
    });
}

#[test]
fn takeover_never_claims_ptes_after_reset_or_ready_handshake_failure() {
    for ready in [false, true] {
        reset();
        MODEL.with(|model| {
            let mut model = model.borrow_mut();
            model.table.fill(0x700001);
            model.gt_handshake = true;
            model.stuck_ready = ready;
            if !ready {
                model.stuck_reset = 1;
            }
        });
        assert!(hardware::Scanout::new(16, device(), 24).is_err());
        MODEL.with(|model| {
            let model = model.borrow();
            assert!(model.table.iter().all(|pte| *pte == 0x700001));
            assert_eq!(model.resets, [32, 32]);
            for base in [0x2000, 0x22000, 0x12000, 0x1a000] {
                assert_eq!(model.mmio[(base + 0xd0) / 4], 1 << 16);
            }
            assert_eq!(model.mmio[SURFACE / 4], 0);
            assert!(model.sleeps.len() < 110);
        });
    }
}

#[test]
fn scanout_can_use_empty_ggtt_entries_above_the_cpu_aperture() {
    reset();
    const APERTURE_PAGES: usize = 128 * 1024 * 1024 / 4096;
    MODEL.with(|model| model.borrow_mut().table[..APERTURE_PAGES].fill(0x700001));
    let mut display = scanout();
    let shared = vec![0x44u8; display.mode.bytes];
    display
        .present(shared.as_ptr() as Word, rect(0, 0))
        .unwrap();
    MODEL.with(|model| {
        let model = model.borrow();
        assert!(model.table[..APERTURE_PAGES]
            .iter()
            .all(|pte| *pte == 0x700001));
        assert_eq!(model.mmio[LIVE / 4] as usize, APERTURE_PAGES * 4096);
    });
}

struct FakeRegisters {
    registers: std::collections::BTreeMap<Word, u32>,
    table: Vec<u64>,
    corrupt: Option<Word>,
}

#[test]
fn inherited_pci_layout_uses_msac_and_reads_64bit_bars_without_writes() {
    for code in [0, 1, 3, 7, 15, 31] {
        let layout = pci_layout::read(|offset, width| match (offset, width) {
            (4, 2) => Ok(6),
            (0x10, 4) => Ok(0x8000_0004),
            (0x14, 4) => Ok(0),
            (0x18, 4) => Ok(12),
            (0x1c, 4) => Ok(1),           // Aperture above 4 GiB.
            (0x62, 1) => Ok(code | 0xe0), // Ignore scratch bits.
            _ => panic!("unexpected config access"),
        })
        .unwrap();
        assert_eq!(layout.registers, 0x8000_0000);
        assert_eq!(layout.aperture, 1usize << 32);
        assert_eq!(
            layout.aperture_bytes,
            (code as usize + 1) * 128 * 1024 * 1024
        );
    }
}

#[test]
fn inherited_pci_layout_rejects_disabled_decode_illegal_sizes_and_unassigned_bars() {
    for (command, size, base) in [
        (0, 1, 0x9000_000c),
        (6, 2, 0x9000_000c),
        (6, 1, 12),
        (6, 3, 0x9000_000c),
        (6, 1, 0x9000_0001),
    ] {
        assert!(pci_layout::read(|offset, width| match (offset, width) {
            (4, 2) => Ok(command),
            (0x10, 4) => Ok(0x8000_0004),
            (0x14 | 0x1c, 4) => Ok(0),
            (0x18, 4) => Ok(base),
            (0x62, 1) => Ok(size),
            _ => panic!("unexpected config access"),
        })
        .is_err());
    }
}
impl Registers for FakeRegisters {
    fn read(&self, offset: Word) -> u32 {
        self.registers.get(&offset).copied().unwrap_or(0)
    }
    fn write(&mut self, offset: Word, value: u32) {
        self.registers.insert(offset, value);
    }
    fn pte(&self, index: Word) -> u64 {
        self.table[index]
    }
    fn write_pte(&mut self, index: Word, value: u64) {
        self.table[index] = value;
        if self.corrupt == Some(index) && value != 0 {
            self.table[index] ^= 0x1000;
        }
    }
}
fn registers() -> FakeRegisters {
    let model = Model::default();
    FakeRegisters {
        registers: model
            .mmio
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, value)| *value != 0)
            .map(|(index, value)| (index * 4, value))
            .collect(),
        table: vec![0; 16],
        corrupt: None,
    }
}

#[test]
fn unsafe_inherited_modes_are_refused_without_register_writes() {
    for (offset, bit) in [
        (CONTROL, 1 << 10),
        (CONTROL, 1 << 15),
        (CONTROL, 1 << 9),
        (CONTROL, 1 << 20),
        (0x43208, 1 << 31),
        (0x64800, 1 << 31),
        (0x45504, 1),
        (0x7018c, 1),
        (0x701a4, 1),
        (0x70280, 1 << 31),
        (0x71180, (1 << 31) | (4 << 24)),
    ] {
        let mut registers = registers();
        *registers.registers.entry(offset).or_default() |= bit;
        let before = registers.registers.clone();
        assert_eq!(
            gen9::discover(&registers, 16 * 1024 * 1024),
            Err(RequestError::Unsupported)
        );
        assert_eq!(registers.registers, before);
    }
}

#[test]
fn ggtt_never_overwrites_present_entries_and_rolls_back_failed_readback() {
    let mut registers = registers();
    registers.table[3] = 0x800001;
    assert_eq!(gen9::free_span(&registers, 16, 4), Ok(4));
    assert_eq!(
        gen9::bind(&mut registers, 2, DMA_BASE, 4),
        Err(RequestError::Protocol)
    );
    assert_eq!(registers.table[2], 0);
    registers.corrupt = Some(6);
    assert_eq!(
        gen9::bind(&mut registers, 4, DMA_BASE, 4),
        Err(RequestError::Protocol)
    );
    assert_eq!(&registers.table[4..8], &[0; 4]);
    assert_eq!(registers.table[3], 0x800001);
    assert_eq!(
        gen9::bind(&mut registers, 4, 1 << 39, 1),
        Err(RequestError::Unsupported)
    );
    assert_eq!(
        gen9::bind(&mut registers, 4, DMA_BASE + 1, 1),
        Err(RequestError::Unsupported)
    );
    assert_eq!(
        gen9::bind(&mut registers, 4, DMA_BASE, usize::MAX),
        Err(RequestError::Unsupported)
    );
}

#[test]
fn ggtt_nonzero_invalid_entries_are_not_mistaken_for_live_mappings() {
    let mut regs = registers();
    regs.table.fill(0xabc000); // Present=0, stale physical-address bits.
    regs.table[2] = 0x123001;
    assert_eq!(gen9::free_span(&regs, 16, 4), Ok(3));
    gen9::bind(&mut regs, 3, DMA_BASE, 4).unwrap();
    assert_eq!(regs.table[2], 0x123001);
    assert_eq!(regs.table[3], DMA_BASE as u64 | 1);
}

#[test]
fn takeover_arena_skips_aperture_active_cursors_and_top_firmware_reservation() {
    let mut regs = registers();
    let pages = (1usize << 32) / 4096;
    let aperture = 128 * 1024 * 1024;
    let original = handoff::arena(&regs, pages, aperture).unwrap();
    regs.registers.insert(0x71080, 0x27); // enabled cursor on pipe B
    regs.registers
        .insert(0x71084, (original.start * 4096) as u32);
    let arena = handoff::arena(&regs, pages, aperture).unwrap();
    assert_eq!(arena.end, original.start);
    assert!(arena.start * 4096 >= aperture);
    assert!(arena.end < pages - 32 * 1024 * 1024 / 4096);
    assert!(handoff::arena(&regs, pages, 1usize << 32).is_err());
}

#[test]
fn damage_rectangles_validate_and_clip_without_overflow() {
    let mode = gen9::discover(&registers(), 16 * 1024 * 1024).unwrap();
    assert_eq!(
        LegacyRect::checked(mode, WIDTH, 1 | (1 << 32)),
        Err(RequestError::InvalidArgument)
    );
    assert_eq!(
        LegacyRect::checked(mode, 0, 0),
        Err(RequestError::InvalidArgument)
    );
    let damage = LegacyRect::checked(mode, 2 | (3 << 32), Word::MAX).unwrap();
    assert_eq!((damage.width, damage.height), (WIDTH - 2, HEIGHT - 3));
}

#[path = "gpu/runtime.rs"]
mod resource_runtime;
pub use resource_runtime::{ipc, request_memory_create, request_notification_port_copy};

const GEN9: topology::Platform =
    topology::Platform::Gen9(nanami_uapi::intel_graphics::Generation::CoffeeLake);

#[test]
fn gen9_fuses_preserve_sparse_slice_and_eu_masks() {
    let mut hw = registers();
    hw.write(0x9120, (5 << 25) | (10 << 20));
    hw.write(0x9134, 0xff11_ff01);
    hw.write(0x9138, u32::MAX);
    hw.write(0x913c, 0x0002_0000);
    let found = topology::Topology::read(&hw, GEN9).unwrap();
    assert_eq!((found.slices(), found.subslices()), (5, 5));
    assert_eq!(found.eu_masks(), &[254, 0, 238, 0, 0, 0, 0, 0, 255, 0, 253, 0]);
    assert_eq!(found.eu_count(), 28);
}

#[test]
fn gen9_rejects_unreadable_or_empty_fuses_and_contradictory_eu_masks() {
    let mut hw = registers();
    for fuse in [0, u32::MAX, (1 << 25) | (15 << 20)] {
        hw.write(0x9120, fuse);
        assert_eq!(
            topology::Topology::read(&hw, GEN9),
            Err(RequestError::Unsupported)
        );
    }
    hw.write(0x9120, 1 << 25);
    hw.write(0x9134, 0x00ff_0000);
    assert_eq!(topology::Topology::read(&hw, GEN9), Err(RequestError::Protocol));
}

#[test]
fn intel_identity_validates_pci_snapshot_and_keeps_broadwell_out_of_gen9_policy() {
    use topology::{Identity, Platform};
    let read = |device, id, class_revision| {
        Identity::read(0x8086, device, 0x030000, |offset| match offset {
            0 => Ok(id),
            8 => Ok(class_revision),
            _ => panic!("unexpected PCI access"),
        })
    };
    let known = read(0x3e92, 0x3e92_8086, 0x0300_000b).unwrap();
    assert_eq!((known.platform, known.revision), (GEN9, 11));
    for id in [0x1602u16, 0x1616, 0x1626] {
        assert_eq!(
            read(id, (u32::from(id) << 16) | 0x8086, 0x0300_0009)
                .unwrap()
                .platform,
            Platform::Broadwell
        );
        assert!(generations::generation(0x8086, id, 0x030000).is_none());
    }
    assert_eq!(
        read(0x3e92, 0x1912_8086, 0x0300_0001),
        Err(RequestError::Protocol)
    );
    assert_eq!(
        read(0x3e92, 0x3e92_8086, 0x0200_0001),
        Err(RequestError::Protocol)
    );
    assert_eq!(
        read(0x162f, 0x162f_8086, 0x0300_0001),
        Err(RequestError::Unsupported)
    );
    assert_eq!(
        read(0x3e92, u32::MAX, u32::MAX),
        Err(RequestError::Protocol)
    );
}

#[test]
fn broadwell_packed_eu_fuses_cross_both_register_boundaries() {
    let mut hw = registers();
    hw.write(0x9120, 7 << 25);
    hw.write(0x9134, 0x0804_0201);
    hw.write(0x9138, 0x8040_2010);
    hw.write(0x913c, 0xffff_ff03);
    let bdw = topology::Platform::Broadwell;
    let found = topology::Topology::read(&hw, bdw).unwrap();
    assert_eq!(found.bytes().len(), 29);
    assert_eq!(
        found.eu_masks(),
        &[254, 253, 251, 247, 239, 223, 191, 127, 252]
    );
    assert_eq!(found.eu_count(), 62);
    hw.write(0x9120, (6 << 25) | (2 << 21) | (1 << 20));
    let sparse = topology::Topology::read(&hw, bdw).unwrap();
    assert_eq!((sparse.slices(), sparse.subslices()), (6, 5));
    assert_eq!(sparse.eu_masks(), &[0, 0, 0, 247, 0, 223, 191, 0, 252]);
    hw.write(0x913c, u32::MAX);
    assert_eq!(
        topology::Topology::read(&hw, bdw),
        Err(RequestError::Protocol)
    );
}

#[test]
#[ignore = "requires the Mesa consumer from tests/graphics/mesa-topology.py"]
fn mesa_reads_packed_and_sparse_intel_fuses() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let consumer = std::env::var_os("NANAMI_MESA_TOPOLOGY").expect("set NANAMI_MESA_TOPOLOGY");
    // Expected physical enable masks. Cover both GT layouts, holes,
    // partially disabled EUs and slice boundaries independent of PCI name.
    for (device, version, slices, subslices) in [
        (0x1616u16, 8, 1u8, 7u8),
        (0x1626, 8, 3, 7),
        (0x1912, 9, 1, 7),
        (0x193b, 9, 5, 5),
        (0x5916, 9, 1, 3),
        (0x5917, 9, 1, 7),
        (0x3e92, 9, 1, 7),
    ] {
        let identity = topology::Identity::read(0x8086, device, 0x030000, |offset| match offset {
            0 => Ok((u32::from(device) << 16) | 0x8086),
            8 => Ok(0x0300_0002),
            _ => unreachable!(),
        })
        .unwrap();
        let mut hw = registers();
        let width = if version == 8 { 3 } else { 4 };
        let disable = (!u32::from(subslices) & ((1 << width) - 1)) << (24 - width);
        hw.write(0x9120, u32::from(slices) << 25 | disable);
        let mut packed = [0xff; 12];
        let mut expected = vec![version, slices.count_ones(), 0, 0];
        for s in 0..3 {
            let present = slices & (1 << s) != 0;
            expected.push(u32::from(present));
            for ss in 0..width {
                let enabled = present && subslices & (1 << ss) != 0;
                let mask = if enabled {
                    0xffu8 ^ (1 << ((s * 3 + ss) % 8))
                } else {
                    0
                };
                packed[s * width + ss] = !mask;
                expected[2] += u32::from(enabled);
                expected[3] += mask.count_ones();
                expected.extend([u32::from(enabled), u32::from(mask)]);
            }
        }
        for (i, bytes) in packed.chunks_exact(4).enumerate() {
            hw.write(
                0x9134 + i * 4,
                u32::from_le_bytes(bytes.try_into().unwrap()),
            );
        }
        let decoded = topology::Topology::read(&hw, identity.platform).unwrap();
        let mut child = Command::new(&consumer)
            .arg(format!("{:04x}", identity.device))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(decoded.bytes())
            .unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "PCI {device:04x} exited with {}",
            result.status
        );
        let actual: Vec<u32> = std::str::from_utf8(&result.stdout)
            .unwrap()
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        assert_eq!(actual, expected, "PCI {device:04x}");
        std::println!(
            "PASS PCI {device:04x} Gen{version} total EUs {}",
            expected[3]
        );
    }
}
