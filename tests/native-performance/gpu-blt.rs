//! Run the real Gen9 BCS/PPGTT driver against a strict command-stream model.
//! This is NOT Intel hardware, GT power-management or cache-coherency validation.
#![allow(dead_code)]
extern crate self as nanami_client;
extern crate self as nanami_runtime;
pub use nanami_uapi::RequestError;
pub type Word = usize;
use std::{
    alloc::{alloc_zeroed, dealloc, Layout as MemoryLayout},
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
};
#[macro_export]
macro_rules! println { ($($arg:tt)*) => {{ let _ = format_args!($($arg)*); }}; }
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/blt.rs"]
mod blt;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/exec.rs"]
mod exec;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/execlist.rs"]
mod execlist;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/gen9.rs"]
mod gen9;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/ppgtt.rs"]
mod ppgtt;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/mesa.rs"]
mod mesa;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/rcs.rs"]
mod rcs;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/softpin.rs"]
mod softpin;
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/topology.rs"]
mod topology;
use gen9::Registers;
use nanami_uapi::gpu::{Layout, Rect};
const PAGE: usize = 4096;
struct Memory {
    physical: Word,
    local: Word,
    bytes: Word,
    release: unsafe fn(Word, Word),
}
impl Drop for Memory {
    fn drop(&mut self) {
        unsafe { (self.release)(self.local, self.bytes) }
    }
}
struct Model {
    memory: Vec<Memory>,
    // The optional host ICD test lends the next allocation a file-backed
    // CPU alias. All physical translations remain private to this model.
    next_grant: Option<Memory>,
    partitions: Vec<(Word, Word)>,
    refuse_partition: bool,
    reject_partition_at: Option<Word>,
    refuse_join: bool,
    frame_slot_gap: Option<Word>,
    reject_recheck: Option<(Word, RequestError)>,
    reject_dma: Vec<(Word, RequestError)>,
    next_physical: Word,
    regs: BTreeMap<Word, u32>,
    ggtt: Vec<u64>,
    writes: Vec<(Word, u32)>,
    elsp: Vec<u32>,
    ids: Vec<u32>,
    delay: usize,
    poll_delay: usize,
    pending: Option<u64>,
    wake: bool,
    stuck: bool,
    completion: bool,
    fence: bool,
    sleeps: usize,
    reset_ready: bool,
    reset_ack: bool,
    expected_pat_bits: u64,
    pat_writable: bool,
    dropped_setup_write: Option<Word>,
    invalid_idle_event: bool,
    flushes: Vec<(Word, Word)>,
    table_barriers: usize,
    local_clock: bool,
    fail_next_sleep: bool,
    clock_ns: Word,
}
impl Default for Model {
    fn default() -> Self {
        let mut ggtt = vec![0; 8192];
        ggtt[0] = 0xdead0001;
        Self {
            memory: Vec::new(),
            next_grant: None,
            partitions: Vec::new(),
            refuse_partition: false,
            reject_partition_at: None,
            refuse_join: false,
            frame_slot_gap: None,
            reject_recheck: None,
            reject_dma: Vec::new(),
            next_physical: 0x1000000,
            regs: [
                (0x2209c, 0),
                (0x223a0, 5),
                (0x40e0, 0x03080703),
                (0x40e4, 0x03030303),
            ]
            .into_iter()
            .collect(),
            ggtt,
            writes: Vec::new(),
            elsp: Vec::new(),
            ids: Vec::new(),
            delay: 0,
            poll_delay: 0,
            pending: None,
            wake: true,
            stuck: false,
            completion: true,
            fence: true,
            sleeps: 0,
            reset_ready: true,
            reset_ack: true,
            expected_pat_bits: 8,
            pat_writable: true,
            dropped_setup_write: None,
            invalid_idle_event: false,
            flushes: Vec::new(),
            table_barriers: 0,
            local_clock: false,
            fail_next_sleep: false,
            clock_ns: 0,
        }
    }
}
impl Model {
    fn local(&self, physical: Word) -> Word {
        let block = self
            .memory
            .iter()
            .find(|block| physical >= block.physical && physical < block.physical + block.bytes)
            .expect("GPU DMA escaped owned memory");
        block.local + physical - block.physical
    }
    fn ggtt(&self, gpu: Word) -> Word {
        let pte = self.ggtt[gpu / PAGE];
        assert_ne!(pte & 1, 0, "unmapped GGTT access");
        self.local((pte as Word & !4095) + gpu % PAGE)
    }
    fn ppgtt(&self, root: Word, gpu: Word) -> Word {
        self.walk(root, gpu).expect("GPU access outside private PPGTT")
    }
    fn walk(&self, root: Word, gpu: Word) -> Option<Word> {
        self.translation(root, gpu)
            .and_then(|(address, writable)| writable.then_some(address))
    }

    // Distinguish a genuine hole (BCS), the read-only zero page (RCS)
    // and a writable caller binding without using the driver's metadata.
    fn translation(&self, root: Word, gpu: Word) -> Option<(Word, bool)> {
        let mut table = root;
        for shift in [39, 30, 21, 12] {
            let pte =
                unsafe { ((self.local(table) as *const u64).add((gpu >> shift) & 511)).read() };
            if pte == 0 {
                return None;
            }
            assert_ne!(pte & 1, 0, "non-present private PPGTT entry");
            if shift == 12 {
                assert_eq!(
                    pte & 0x98,
                    self.expected_pat_bits,
                    "PPGTT must select the validated WB/LLC private-PAT entry"
                );
                let physical = (pte as Word & !4095) + gpu % PAGE;
                return Some((self.local(physical), pte & 2 != 0));
            }
            assert_eq!(pte & 3, 3, "malformed private PPGTT directory");
            table = pte as Word & !4095;
        }
        unreachable!()
    }
    fn execute(&mut self, descriptor: u64) {
        assert_eq!(descriptor & 0x119, 0x119); // valid, privileged, 48-bit PPGTT.
        let context = self.ggtt((descriptor as Word & 0xfffff000) + PAGE);
        let regs = unsafe { std::slice::from_raw_parts(context as *const u32, PAGE / 4) };
        // Independently check Gen9's context register layout, not the older
        // Gen8 11-register prologue that the previous model also assumed.
        assert_eq!(regs[1], (0x22 << 23) | (1 << 12) | 27);
        assert_eq!(regs[0x21], (0x22 << 23) | (1 << 12) | 17);
        assert_eq!(regs[0x41], (0x22 << 23) | (1 << 12) | 1);
        assert_eq!(regs[0x42], 0x22200);
        assert_eq!(regs[0x51], (0x22 << 23) | (1 << 12) | 87);
        let group = [
            0x22028, 0x2209c, 0x220c0, 0x22178, 0x2217c, 0x22358, 0x22170, 0x22150, 0x22154,
            0x22158, 0x2241c,
        ];
        for (index, register) in group.into_iter().enumerate() {
            assert_eq!(regs[0x52 + index * 2], register);
        }
        for index in 0..32 {
            assert_eq!(regs[0x68 + index * 2], 0x22600 + index as u32 * 4);
        }
        assert_eq!(regs[0xa8], 0x22068);
        assert_eq!(regs[0xaa], 0x0a << 23);
        assert_eq!(regs[0x18], 0x221c0);
        assert_eq!(regs[0x1a], 0x221c4);
        assert_eq!(regs[0x1c], 0x221c8);
        assert_eq!(regs[0x54], 0x2209c);
        assert_eq!(regs[0x55] & (1 << 24), 1 << 24); // masked STOP_RING clear
        assert_eq!(regs[0x03] >> 16, 15); // explicitly disable RS ctx too
        assert_eq!(regs[0x02], 0x22244);
        assert_eq!(regs[0x23], 0);
        assert_eq!(regs[0x0b], 1);
        assert_eq!([regs[0x19], regs[0x1b], regs[0x1d]], [0; 3]); // no RCS indirect context
        let root = regs[0x33] as Word | ((regs[0x31] as Word) << 32);
        let tail = regs[0x07] as usize;
        assert!(tail <= PAGE && tail % 8 == 0);
        assert_eq!(regs[0x05], 0);
        let ring = unsafe {
            std::slice::from_raw_parts(self.ggtt(regs[0x09] as Word) as *const u32, tail / 4)
        }
        .to_vec();
        let id = (descriptor >> 32) as u32;
        self.ids.push(id);
        let mut cursor = 0;
        while cursor < ring.len() {
            let command = ring[cursor];
            match command {
                0 => cursor += 1,
                value if value == (0x08 << 23) | 1 => cursor += 1,
                value if value >> 23 == 0x26 => {
                    assert_eq!(value & 0xff, 2);
                    assert_ne!(value & (1 << 14), 0);
                    assert_eq!(ring[cursor + 1] & 7, 4);
                    let address = self.ggtt((ring[cursor + 1] & !7) as Word);
                    if self.fence {
                        unsafe {
                            (address as *mut u32).write(ring[cursor + 3]);
                        }
                    }
                    cursor += 4;
                }
                value if value >> 22 == (2 << 7) | 0x50 => {
                    assert_eq!(value & 255, 5);
                    assert_eq!(ring[cursor + 1] & 0xffff0000, (3 << 24) | (0xf0 << 16));
                    let pitch = (ring[cursor + 1] & 0xffff) as Word;
                    let x0 = (ring[cursor + 2] & 0xffff) as Word;
                    let y0 = (ring[cursor + 2] >> 16) as Word;
                    let x1 = (ring[cursor + 3] & 0xffff) as Word;
                    let y1 = (ring[cursor + 3] >> 16) as Word;
                    assert_eq!(ring[cursor + 5], 0);
                    for y in y0..y1 {
                        for x in x0..x1 {
                            let destination =
                                self.ppgtt(root, ring[cursor + 4] as Word + y * pitch + x * 4);
                            unsafe {
                                (destination as *mut u32).write(ring[cursor + 6]);
                            }
                        }
                    }
                    cursor += 7;
                }
                value if value >> 22 == (2 << 7) | 0x53 => {
                    assert_eq!(value & 255, 8);
                    assert_eq!(ring[cursor + 1] & 0xffff0000, (3 << 24) | (0xcc << 16));
                    let pitch = (ring[cursor + 1] & 0xffff) as Word;
                    let sx = (ring[cursor + 6] & 0xffff) as Word;
                    let sy = (ring[cursor + 6] >> 16) as Word;
                    let tx = (ring[cursor + 2] & 0xffff) as Word;
                    let ty = (ring[cursor + 2] >> 16) as Word;
                    let width = (ring[cursor + 3] & 0xffff) as Word - tx;
                    let height = (ring[cursor + 3] >> 16) as Word - ty;
                    for row in 0..height {
                        for column in 0..width {
                            let source = self.ppgtt(
                                root,
                                ring[cursor + 8] as Word
                                    + (sy + row) * ring[cursor + 7] as Word
                                    + (sx + column) * 4,
                            );
                            let target = self.ppgtt(
                                root,
                                ring[cursor + 4] as Word + (ty + row) * pitch + (tx + column) * 4,
                            );
                            unsafe {
                                (target as *mut u32).write((source as *const u32).read());
                            }
                        }
                    }
                    cursor += 10;
                }
                _ => panic!("Unexpected BCS packet {command:#x}"),
            }
        }
        self.regs.insert(0x2209c, 1 << 9);
        self.regs.insert(0x22034, tail as u32);
        self.regs.insert(0x22030, tail as u32);
        if self.completion || self.invalid_idle_event {
            let index = ((self.regs[&0x223a0] & 7) + 1) % 6;
            let status = if self.invalid_idle_event {
                // Only bit 0 is defined. Deliberately give the other fields
                // misleading values, including our ID and CONTEXT_COMPLETE.
                1 | (1 << 4)
            } else {
                (1 << 4) | (1 << 3)
            };
            self.regs.insert(0x22370 + index as usize * 8, status);
            self.regs.insert(0x22374 + index as usize * 8, id);
            let previous = self.regs[&0x223a0];
            self.regs.insert(0x223a0, (previous & !7) | index);
        }
    }
}
thread_local! { static MODEL: Rc<RefCell<Model>> = Rc::new(RefCell::new(Model::default())); }
#[derive(Clone)]
struct Hardware(Rc<RefCell<Model>>);
fn reset() -> Hardware {
    MODEL.with(|model| {
        *model.borrow_mut() = Model::default();
        Hardware(model.clone())
    })
}
impl Registers for Hardware {
    fn read(&self, offset: Word) -> u32 {
        let mut model = self.0.borrow_mut();
        if offset == 0x223a0 && model.poll_delay != 0 && !model.stuck && model.pending.is_some() {
            model.poll_delay -= 1;
            if model.poll_delay == 0 {
                let descriptor = model.pending.take().unwrap();
                model.execute(descriptor);
            }
        }
        if matches!(offset, 0x40e0 | 0x40e4)
            && model.regs.get(&0xd84).copied().unwrap_or(0) & 2 == 0
        {
            return u32::MAX; // PAT belongs to the render forcewake domain.
        }
        model.regs.get(&offset).copied().unwrap_or(0)
    }
    fn write(&mut self, offset: Word, value: u32) {
        let mut model = self.0.borrow_mut();
        model.writes.push((offset, value));
        if model.dropped_setup_write == Some(offset)
            || matches!(offset, 0x40e0 | 0x40e4) && !model.pat_writable
        {
            return;
        }
        if matches!(
            offset,
            0xa188 | 0xa278 | 0x220d0 | 0x2209c | 0x2229c | 0x223a0
        ) {
            let mask = value >> 16;
            let previous = model.regs.get(&offset).copied().unwrap_or(0);
            model
                .regs
                .insert(offset, (previous & !mask) | (value & mask));
            if matches!(offset, 0xa188 | 0xa278) && model.wake {
                let requested = model.regs[&offset] & 0xffff;
                let ack = if offset == 0xa188 { 0x130044 } else { 0xd84 };
                model.regs.insert(ack, requested);
            }
            if offset == 0x220d0 && value & 1 != 0 && model.reset_ready {
                *model.regs.get_mut(&offset).unwrap() |= 2;
            }
        } else if offset == 0x941c && model.reset_ack {
            assert_eq!(value, 8, "must only reset BCS, not display/other engines");
            assert_eq!(model.regs[&0x220d0] & 2, 2, "reset without READY handshake");
            model.regs.insert(offset, 0);
            for register in [0x2203c, 0x22030, 0x22034, 0x2209c] {
                model.regs.insert(register, 0);
            }
        } else {
            model.regs.insert(offset, value);
        }
        if offset == 0x22230 {
            model.elsp.push(value);
            if model.elsp.len() == 4 {
                let descriptor = (model.elsp[2] as u64) << 32 | model.elsp[3] as u64;
                assert_eq!(&model.elsp[..2], &[0, 0]);
                model.elsp.clear();
                model.regs.insert(0x2209c, 0);
                if model.stuck || model.delay != 0 || model.poll_delay != 0 {
                    model.pending = Some(descriptor);
                } else {
                    model.execute(descriptor);
                }
            }
        }
    }
    fn pte(&self, index: Word) -> u64 {
        self.0.borrow().ggtt[index]
    }
    fn write_pte(&mut self, index: Word, value: u64) {
        assert_ne!(index, 0);
        self.0.borrow_mut().ggtt[index] = value;
    }
}
pub fn prepare_render_dma_pages(local: Word, bytes: Word) -> Result<(), RequestError> {
    MODEL.with(|model| {
        let mut model = model.borrow_mut();
        let grant = model.memory.iter().any(|m| m.local == local && m.bytes == bytes);
        if grant {
            if model.partitions.contains(&(local, bytes)) {
                assert!(model.frame_slot_gap.is_some());
                if let Some((at, error)) = model.reject_recheck {
                    if local == at { return Err(error); }
                }
            }
        } else {
            // A union may begin or end inside a previously split grant.
            let mut first = None;
            for offset in (0..bytes).step_by(PAGE) {
                let p = local + offset;
                let grant = model.memory.iter()
                    .find(|m| m.local <= p && p < m.local + m.bytes).unwrap();
                assert!(grant.bytes == PAGE ||
                    model.partitions.iter().any(|&(a, n)| a <= p && p < a + n));
                let physical = grant.physical + (p - grant.local);
                assert_eq!(physical, *first.get_or_insert(physical) + offset);
            }
            if model.refuse_join {
                return Err(RequestError::Transport);
            }
        }
        if model.frame_slot_gap.is_some_and(|gap| local < gap && gap < local + bytes) {
            return Err(RequestError::Status(nanami_uapi::os::OS_RESPONSE_ILLEGAL_OPERATION));
        }
        model.partitions.push((local, bytes));
        if model.refuse_partition || model.reject_partition_at == Some(local) {
            return Err(RequestError::Transport);
        }
        Ok(())
    })
}
pub fn request_page_aligned_dma(bytes: Word) -> Result<(Word, Word), RequestError> {
    if let Some((expected, error)) = MODEL.with(|model| model.borrow_mut().reject_dma.pop()) {
        assert_eq!(bytes, expected);
        return Err(error);
    }
    request_dma(bytes)
}

pub fn request_dma(bytes: Word) -> Result<(Word, Word), RequestError> {
    MODEL.with(|model| {
        let mut model = model.borrow_mut();
        let physical = model.next_physical;
        model.next_physical += bytes;
        let mut memory = model.next_grant.take().unwrap_or_else(|| Memory {
            physical,
            local: unsafe { alloc_zeroed(MemoryLayout::from_size_align(bytes, PAGE).unwrap()) }
                as Word,
            bytes,
            release: |ptr, len| unsafe {
                dealloc(
                    ptr as *mut u8,
                    MemoryLayout::from_size_align(len, PAGE).unwrap(),
                );
            },
        });
        memory.physical = physical;
        assert_eq!(memory.bytes, bytes);
        let local = memory.local;
        assert_ne!(local, 0);
        model.memory.push(memory);
        Ok((physical, local))
    })
}
#[cfg(target_arch = "x86_64")]
#[path = "../../nanami/servers/core-services/intel-graphics-server/src/x86_64/cache.rs"]
mod host_cache;

pub mod cache {
    pub fn finish_flush() {
        #[cfg(target_arch = "x86_64")]
        if HOST_FLUSH.get() {
            return crate::host_cache::finish_flush();
        }
        crate::MODEL.with(|model| model.borrow_mut().table_barriers += 1);
    }
    pub fn flush_lines(address: usize, bytes: usize) {
        #[cfg(target_arch = "x86_64")]
        if HOST_FLUSH.get() {
            return crate::host_cache::flush_lines(address, bytes);
        }
        flush(address, bytes);
    }
    #[cfg(target_arch = "x86_64")]
    std::thread_local! { pub static HOST_FLUSH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    pub fn flush(address: usize, bytes: usize) {
        #[cfg(target_arch = "x86_64")]
        if HOST_FLUSH.get() {
            return crate::host_cache::flush(address, bytes);
        }
        crate::MODEL.with(|model| model.borrow_mut().flushes.push((address, bytes)));
    }
    pub fn flush_rect(_: usize, _: usize, _: nanami_uapi::gpu::Rect) {}
}
pub mod timer {
    pub struct MonotonicReader;
    impl MonotonicReader {
        pub fn new() -> Self {
            Self
        }
        pub fn sample(&mut self, _: usize) -> Result<(usize, usize), crate::RequestError> {
            crate::MODEL.with(|model| {
                let mut model = model.borrow_mut();
                model.clock_ns += 1000;
                Ok((model.clock_ns, 1_000_000_000))
            })
        }
        pub fn local_nanoseconds(&mut self) -> Option<usize> {
            if !self.uses_local_counter() { return None; }
            Some(self.sample(0).ok()?.0)
        }
        pub fn uses_local_counter(&self) -> bool {
            crate::MODEL.with(|model| model.borrow().local_clock)
        }
    }
    pub fn timer_service_sleep_milliseconds(
        _: usize,
        milliseconds: usize,
    ) -> Result<(), crate::RequestError> {
        assert_eq!(milliseconds, 1);
        if crate::MODEL.with(|m| core::mem::take(&mut m.borrow_mut().fail_next_sleep)) {
            return Err(crate::RequestError::Transport);
        }
        crate::MODEL.with(|model| {
            let mut model = model.borrow_mut();
            model.sleeps += 1;
            if !model.stuck && model.pending.is_some() {
                model.delay = model.delay.saturating_sub(1);
                if model.delay == 0 {
                    let descriptor = model.pending.take().unwrap();
                    model.execute(descriptor);
                }
            }
        });
        Ok(())
    }
}
fn surface(hardware: &mut Hardware, engine: &mut blt::Engine, layout: Layout) -> (Word, Word) {
    let (physical, local) = request_dma(layout.bytes).unwrap();
    let start = gen9::free_span(hardware, 8192, layout.bytes / PAGE).unwrap();
    gen9::bind(hardware, start, physical, layout.bytes / PAGE).unwrap();
    engine.map(start * PAGE, physical, layout.bytes).unwrap();
    (start * PAGE, local)
}

#[test]
fn self_test_and_real_bcs_packets_fill_copy_and_keep_padding_unchanged() {
    let mut hardware = reset();
    let mut engine = blt::Engine::new(&mut hardware, 8192, 24).unwrap();
    let layout = Layout::new(80, 40, 384).unwrap();
    let (source, source_local) = surface(&mut hardware, &mut engine, layout);
    let (target, target_local) = surface(&mut hardware, &mut engine, layout);
    let rect = Rect {
        x: 2,
        y: 3,
        width: 7,
        height: 9,
    };
    engine
        .fill(
            &mut hardware,
            source,
            layout,
            source_local,
            rect,
            0x89abcdef,
        )
        .unwrap();
    engine
        .copy(
            &mut hardware,
            source,
            layout,
            source_local,
            target,
            layout,
            target_local,
            rect,
            11,
            12,
        )
        .unwrap();
    let pixels =
        unsafe { std::slice::from_raw_parts(target_local as *const u32, layout.bytes / 4) };
    for y in 0..40 {
        for x in 0..96 {
            let expected = if (12..21).contains(&y) && (11..18).contains(&x) {
                0x89abcdef
            } else {
                0
            };
            assert_eq!(pixels[y * 96 + x], expected);
        }
    }
    let model = hardware.0.borrow();
    assert_eq!(model.ids, [1, 2, 3, 4]);
    assert_eq!(model.ggtt[0], 0xdead0001);
    assert!(model.writes.iter().all(|(register, _)| matches!(
        *register,
        0xa188
            | 0xa278
            | 0x220d0
            | 0x941c
            | 0x101008
            | 0x22098
            | 0x220a8
            | 0x223a0
            | 0x22080
            | 0x2229c
            | 0x2209c
            | 0x22230
    )));
}

#[test]
fn completed_contexts_allow_repeated_submission_and_csb_wrap() {
    let mut hardware = reset();
    let mut engine = blt::Engine::new(&mut hardware, 8192, 24).unwrap();
    let layout = Layout::new(16, 16, 64).unwrap();
    let (gpu, local) = surface(&mut hardware, &mut engine, layout);
    hardware.0.borrow_mut().delay = 2;
    for color in 0..18 {
        engine
            .fill(
                &mut hardware,
                gpu,
                layout,
                local,
                Rect {
                    x: 0,
                    y: 0,
                    width: 16,
                    height: 16,
                },
                color,
            )
            .unwrap();
        assert_eq!(unsafe { (local as *const u32).read() }, color);
    }
    assert_eq!(hardware.0.borrow().ids.len(), 20);
    assert!(!engine.failed);
}

#[test]
fn short_jobs_retire_without_sleep_and_publish_only_changed_command_storage() {
    let mut hardware = reset();
    let mut engine = blt::Engine::new(&mut hardware, 8192, 24).unwrap();
    let layout = Layout::new(16, 16, 64).unwrap();
    let (gpu, local) = surface(&mut hardware, &mut engine, layout);
    let sleeps = {
        let mut model = hardware.0.borrow_mut();
        model.poll_delay = 4;
        model.flushes.clear();
        model.sleeps
    };
    engine
        .fill(
            &mut hardware,
            gpu,
            layout,
            local,
            Rect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            0x12345678,
        )
        .unwrap();
    let model = hardware.0.borrow();
    assert_eq!(model.sleeps, sleeps);
    assert_eq!(unsafe { (local as *const u32).read() }, 0x12345678);
    assert!(model.flushes.iter().all(|(_, bytes)| *bytes <= PAGE));
    assert_eq!(
        model.flushes.iter().map(|(_, bytes)| bytes).sum::<usize>(),
        PAGE + 64 + 64 + 64
    );
}

#[test]
fn local_clock_bounds_the_fast_poll_window_before_falling_back_to_sleep() {
    for (polls, sleeps) in [(64, 0), (200, 1)] {
        let mut hardware = reset();
        hardware.0.borrow_mut().local_clock = true;
        let mut engine = blt::Engine::new(&mut hardware, 8192, 24).unwrap();
        let layout = Layout::new(16, 16, 64).unwrap();
        let (gpu, local) = surface(&mut hardware, &mut engine, layout);
        let previous = hardware.0.borrow().sleeps;
        hardware.0.borrow_mut().poll_delay = polls;
        engine
            .fill(
                &mut hardware,
                gpu,
                layout,
                local,
                Rect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                },
                0x12345678,
            )
            .unwrap();
        assert_eq!(hardware.0.borrow().sleeps - previous, sleeps);
        assert!(!engine.failed);
    }
}

#[test]
fn neither_a_breadcrumb_nor_context_completion_alone_retires_dma() {
    for fence in [true, false] {
        let mut hardware = reset();
        let mut engine = blt::Engine::new(&mut hardware, 8192, 24).unwrap();
        let layout = Layout::new(16, 16, 64).unwrap();
        let (gpu, local) = surface(&mut hardware, &mut engine, layout);
        hardware.0.borrow_mut().fence = fence;
        hardware.0.borrow_mut().completion = !fence;
        let before = hardware.0.borrow().ggtt.clone();
        let start = hardware.0.borrow().writes.len();
        assert!(engine
            .fill(
                &mut hardware,
                gpu,
                layout,
                local,
                Rect {
                    x: 0,
                    y: 0,
                    width: 16,
                    height: 16
                },
                1
            )
            .is_err());
        assert!(engine.failed);
        assert!(engine.unmap(gpu, layout.bytes).is_err());
        assert_eq!(hardware.0.borrow().ggtt, before);
        let model = hardware.0.borrow();
        let writes = &model.writes[start..];
        let stop = writes.iter().position(|v| *v == (0x2209c, 0x0100_0100)).unwrap();
        let request = writes.iter().position(|v| *v == (0x220d0, 0x1_0001)).unwrap();
        assert!(stop < request);
        assert_eq!(writes.iter().filter(|&&v| v == (0x941c, 8)).count(), 2);
    }
}

#[test]
fn undefined_fields_in_idle_to_active_csb_do_not_retire_the_context() {
    let mut hardware = reset();
    let mut engine = blt::Engine::new(&mut hardware, 8192, 24).unwrap();
    let layout = Layout::new(16, 16, 64).unwrap();
    let (gpu, local) = surface(&mut hardware, &mut engine, layout);
    hardware.0.borrow_mut().completion = false;
    hardware.0.borrow_mut().invalid_idle_event = true;
    let before = hardware.0.borrow().ggtt.clone();
    let rect = Rect {
        x: 0,
        y: 0,
        width: 16,
        height: 16,
    };
    assert!(engine
        .fill(&mut hardware, gpu, layout, local, rect, 1)
        .is_err());
    assert!(engine.failed);
    assert!(engine.unmap(gpu, layout.bytes).is_err());
    assert_eq!(hardware.0.borrow().ggtt, before);
}

#[test]
fn gen9_blt_packets_match_literal_prm_vectors_and_signed_pitch_bounds() {
    // KBL Vol 2a XY_COLOR_BLT/XY_SRC_COPY_BLT, with linear-byte pitch
    // cross-checked against Intel IGT intel_blt_copy (tiled pitch differs).
    let source = Layout::new(80, 40, 384).unwrap();
    let target = Layout::new(96, 48, 512).unwrap();
    let rect = Rect {
        x: 2,
        y: 3,
        width: 7,
        height: 9,
    };
    assert_eq!(
        blt::commands::fill(0x02000000, source, rect, 0x12345678).unwrap(),
        [0x54300005, 0x03f00180, 0x00030002, 0x000c0009, 0x02000000, 0, 0x12345678]
    );
    assert_eq!(
        blt::commands::copy(0x02000000, source, 0x03000000, target, rect, 11, 12).unwrap(),
        [
            0x54f00008, 0x03cc0200, 0x000c000b, 0x00150012, 0x03000000, 0, 0x00030002, 384,
            0x02000000, 0
        ]
    );
    assert_eq!(
        blt::commands::flush(0x04000200, 7, true),
        [0x13044002, 0x04000204, 0, 7]
    );
    assert_eq!(
        blt::commands::flush(0x04000200, 8, false),
        [0x13004002, 0x04000204, 0, 8]
    );
    assert!(Layout::new(16, 16, 32704).is_some());
    assert!(Layout::new(16, 16, 32768).is_none()); // negative signed 16-bit pitch
    let forged = Layout {
        width: 16,
        height: 16,
        stride: 32768,
        bytes: 524288,
    };
    assert!(blt::commands::fill(0x02000000, forged, rect, 0).is_err());
    assert!(blt::commands::copy(0x02000000, forged, 0x03000000, target, rect, 0, 0).is_err());
    assert!(blt::commands::copy(0x02000000, source, 0x03000000, forged, rect, 0, 0).is_err());
    assert!(blt::commands::fill(0xfffff000, source, rect, 0).is_err());
}

#[test]
fn busy_engine_or_existing_forcewake_owner_is_not_reprogrammed() {
    for existing_owner in [false, true] {
        let mut hardware = reset();
        if existing_owner {
            hardware.0.borrow_mut().regs.insert(0xa188, 2);
        } else {
            hardware.0.borrow_mut().regs.insert(0x2209c, 0);
            hardware.0.borrow_mut().regs.insert(0x2203c, 1);
        }
        assert!(blt::Engine::new(&mut hardware, 8192, 24).is_err());
        assert!(hardware.0.borrow().memory.is_empty());
        assert!(hardware
            .0
            .borrow()
            .writes
            .iter()
            .all(|(register, _)| matches!(*register, 0xa188 | 0xa278)));
    }
}

#[test]
fn firmware_kernel_forcewake_is_preserved_while_user_client_initializes_disabled_bcs() {
    let mut hardware = reset();
    hardware.0.borrow_mut().regs.extend([
        (0xa188, 1),
        (0x130044, 1),
        (0xa278, 1),
        (0xd84, 1),
        (0x203c, 0x1234),
        (0x7019c, 0x4000),
    ]);
    blt::Engine::new(&mut hardware, 8192, 24).unwrap();
    let model = hardware.0.borrow();
    assert_eq!(model.regs[&0xa188], 3);
    assert_eq!(model.regs[&0xa278], 3);
    assert_eq!(model.regs[&0x203c], 0x1234); // other engine left untouched
    assert_eq!(model.regs[&0x7019c], 0x4000); // display untouched
    assert_eq!(model.writes.iter().filter(|(r, _)| *r == 0x941c).count(), 2);
}

#[test]
fn reset_failures_do_not_allocate_dma_and_release_only_our_forcewake_bits() {
    for ready in [false, true] {
        let mut hardware = reset();
        {
            let mut model = hardware.0.borrow_mut();
            model.reset_ready = ready;
            model.reset_ack = !ready;
            model
                .regs
                .extend([(0xa188, 1), (0x130044, 1), (0xa278, 1), (0xd84, 1)]);
        }
        assert!(blt::Engine::new(&mut hardware, 8192, 24).is_err());
        let model = hardware.0.borrow();
        assert!(model.memory.is_empty());
        assert_eq!(model.regs[&0xa188], 1);
        assert_eq!(model.regs[&0xa278], 1);
        assert!(model.sleeps <= 50);
    }
}

#[test]
fn ignored_bcs_setup_write_keeps_firmware_and_releases_wake_before_first_post() {
    for register in [0x22080, 0x2229c, 0x223a0] {
        let mut hardware = reset();
        let before = hardware.0.borrow().ggtt.clone();
        {
            let mut model = hardware.0.borrow_mut();
            model.dropped_setup_write = Some(register);
            model.regs.insert(0x223a0, 3);
        }
        assert!(matches!(
            blt::Engine::new(&mut hardware, 8192, 24),
            Err(RequestError::Protocol)
        ));
        let model = hardware.0.borrow();
        assert!(model.writes.iter().any(|&(reg, _)| reg == register));
        assert!(!model.writes.iter().any(|&(reg, _)| reg == 0x22230));
        assert_eq!(model.ggtt, before);
        assert_eq!(model.regs[&0xa188], 0);
        assert_eq!(model.regs[&0xa278], 0);
    }
}

#[test]
fn missing_wake_or_llc_policy_never_submits_a_context() {
    for missing_wake in [false, true] {
        let mut hardware = reset();
        {
            let mut model = hardware.0.borrow_mut();
            model.wake = !missing_wake;
            if !missing_wake {
                model.regs.insert(0x40e0, 0x03030303);
            }
        }
        assert!(blt::Engine::new(&mut hardware, 8192, 24).is_err());
        let model = hardware.0.borrow();
        assert!(model.memory.is_empty());
        assert!(model.ids.is_empty());
        assert!(!model.writes.iter().any(|(reg, _)| *reg == 0x22230));
        assert_eq!(model.regs.get(&0xa188).copied().unwrap_or(0), 0);
        assert_eq!(model.regs.get(&0xa278).copied().unwrap_or(0), 0);
    }
}

#[test]
fn a_posted_self_test_timeout_keeps_all_dma_mappings_and_forcewake_pinned() {
    let mut hardware = reset();
    hardware.0.borrow_mut().stuck = true;
    assert!(blt::Engine::new(&mut hardware, 8192, 24).is_err());
    let model = hardware.0.borrow();
    assert!(model.pending.is_some());
    assert!(!model.memory.is_empty());
    assert!(model.ggtt.iter().filter(|pte| **pte & 1 != 0).count() >= 7);
    assert_eq!(model.regs[&0xa188] & 2, 2);
    assert_eq!(model.regs[&0xa278] & 2, 2);
    // 1 ms for initial BCS reset, 200 ms for the descriptor and up to
    // 50 ms for the independent STOP_RING handshake. No reset while busy.
    assert!(model.sleeps <= 251);
    assert_eq!(model.regs[&0x2209c] & 0x300, 0x100);
    assert_eq!(model.writes.iter().filter(|&&v| v == (0x941c, 8)).count(), 2);
}

#[test]
fn all_wb_pat_is_initialized_only_with_exclusive_retired_gt_ownership() {
    for retired in [false, true] {
        let mut hardware = reset();
        {
            let mut model = hardware.0.borrow_mut();
            model.regs.insert(0x40e0, 0x03030303);
            model.expected_pat_bits = 0x98;
        }
        if retired {
            blt::Engine::after_gt_retirement(&mut hardware, 8192, 24).unwrap();
        } else {
            assert!(blt::Engine::new(&mut hardware, 8192, 24).is_err());
        }
        let model = hardware.0.borrow();
        assert_eq!(model.regs[&0x40e0], 0x03030303);
        if retired {
            assert_eq!(model.regs[&0x40e4], 0x07030303);
            assert_eq!(model.ids, [1, 2]); // actual fill/copy canaries passed
        } else {
            assert_eq!(model.regs[&0x40e4], 0x03030303);
            assert!(model.memory.is_empty());
            assert!(!model
                .writes
                .iter()
                .any(|(r, _)| matches!(*r, 0x40e0 | 0x40e4)));
        }
    }
}

#[test]
fn each_private_pat_index_uses_the_prm_pat_pcd_pwt_leaf_bits() {
    for (index, bits) in [0, 8, 16, 24, 128, 136, 144, 152].into_iter().enumerate() {
        let mut hardware = reset();
        // Memory type and target cache are independent. Require WB + LLC,
        // preserve age bits, and do not accept WB with no cache target.
        let pat = (0x0303030303030303u64 & !(255 << (index * 8))) | (0x37 << (index * 8));
        {
            let mut model = hardware.0.borrow_mut();
            model.regs.insert(0x40e0, pat as u32);
            model.regs.insert(0x40e4, (pat >> 32) as u32);
            model.expected_pat_bits = bits;
        }
        blt::Engine::new(&mut hardware, 8192, 24).unwrap();
        let model = hardware.0.borrow();
        assert_eq!(model.ids.len(), 2); // real fill/copy interpreted through PPGTT
        assert!(!model
            .writes
            .iter()
            .any(|(register, _)| matches!(*register, 0x40e0 | 0x40e4 | 0x40e8)));
    }
}

#[test]
fn failed_private_pat_readback_aborts_before_any_dma_or_submission() {
    let mut hardware = reset();
    {
        let mut model = hardware.0.borrow_mut();
        model.regs.insert(0x40e0, 0x03030303);
        model.pat_writable = false;
    }
    assert!(blt::Engine::after_gt_retirement(&mut hardware, 8192, 24).is_err());
    let model = hardware.0.borrow();
    assert!(model.memory.is_empty());
    assert!(model.ids.is_empty());
    assert_eq!(model.regs[&0x40e4], 0x03030303);
    assert_eq!(model.regs[&0xa188] & 2, 0);
    assert_eq!(model.regs[&0xa278] & 2, 0);
}

#[test]
fn memory_type_without_the_llc_target_is_not_a_cached_surface_policy() {
    for entry in [0u64, 1, 2, 3, 4, 5, 6, 11, 15] {
        let mut hardware = reset();
        let entries = entry * 0x0101010101010101;
        hardware
            .0
            .borrow_mut()
            .regs
            .extend([(0x40e0, entries as u32), (0x40e4, (entries >> 32) as u32)]);
        assert!(blt::Engine::new(&mut hardware, 8192, 24).is_err());
        let model = hardware.0.borrow();
        assert!(model.memory.is_empty());
        assert!(model.ids.is_empty());
        assert!(!model
            .writes
            .iter()
            .any(|(reg, _)| matches!(*reg, 0x40e0 | 0x40e4)));
    }
}

#[test]
fn private_ppgtt_rejects_double_mapping_and_can_unmap_then_rebind() {
    let mut hardware = reset();
    let mut engine = blt::Engine::new(&mut hardware, 8192, 24).unwrap();
    let layout = Layout::new(16, 16, 64).unwrap();
    let (gpu, _) = surface(&mut hardware, &mut engine, layout);
    let (physical, _) = request_dma(PAGE).unwrap();
    assert!(engine.map(gpu, physical, PAGE).is_err());
    engine.unmap(gpu, PAGE).unwrap();
    engine.map(gpu, physical, PAGE).unwrap();
    assert!(engine.map(1usize << 32, physical, PAGE).is_err());
    assert!(engine.map(gpu + 1, physical, PAGE).is_err());
}

#[path = "gpu/exec.rs"]
mod exec_tests;
#[path = "gpu/rcs.rs"]
mod render_tests;
#[path = "gpu/softpin.rs"]
mod softpin_tests;
#[path = "gpu/leaf.rs"]
mod leaf_tests;

/// Measure CPU table maintenance only. The allocator supplies host pages,
/// while cache writeback uses the driver's actual CLFLUSH and MFENCE path.
#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "run optimized on an otherwise idle x86-64 host"]
fn ppgtt_bind_benchmark() {
    use std::time::Instant;
    reset();
    cache::HOST_FLUSH.set(true);
    let mut table = ppgtt::PageTables::new(0).unwrap();
    let base = 0x2000_0000;
    for mib in [1, 8, 64] {
        let bytes = mib * (1 << 20);
        let mut samples = Vec::new();
        for n in 0..12 {
            let start = Instant::now();
            table.map(base, 0x4000_0000, bytes).unwrap();
            table.unmap(base, bytes);
            if n != 0 {
                samples.push(start.elapsed().as_nanos());
            }
        }
        samples.sort_unstable();
        std::println!(
            "ppgtt {mib} MiB bind+unbind median={} us",
            samples[5] as f64 / 1000.0
        );
    }
    cache::HOST_FLUSH.set(false);
}

#[test]
fn sparse_ppgtt_crosses_all_directory_boundaries_and_reuses_empty_tables() {
    let hardware = reset();
    let mut tables = ppgtt::PageTables::new(8).unwrap();
    let (physical, local) = request_dma(3 * PAGE).unwrap();
    for shift in [39, 21, 30, 32, 47] {
        let start = (1usize << shift) - PAGE;
        tables.map(start, physical, 3 * PAGE).unwrap();
        for offset in [0, PAGE, 3 * PAGE - 1] {
            assert_eq!(
                hardware.0.borrow().ppgtt(tables.root(), start + offset),
                local + offset
            );
        }
        let allocated = hardware.0.borrow().memory.len();
        hardware.0.borrow_mut().flushes.clear();
        tables.unmap(start, 3 * PAGE);
        tables.map(start, physical, 3 * PAGE).unwrap();
        assert_eq!(hardware.0.borrow().memory.len(), allocated);
        let model = hardware.0.borrow();
        let lengths: Vec<_> = model.flushes.iter().map(|(_, len)| *len).collect();
        assert_eq!(lengths, [8, 16, 8, 16]);
    }
}

#[test]
fn render_ppgtt_covers_the_resident_heap_and_bounds_sparse_binds() {
    use nanami_uapi::intel_graphics::Platform;
    let hardware = reset();
    let mut tables = ppgtt::PageTables::for_render(8, Platform::Broadwell).unwrap();
    let (physical, local) = request_dma(PAGE).unwrap();
    // Cover the full 1664 MiB pool plus room for split mappings
    // without committing the equivalent amount of host memory.
    const LEAVES: Word = 1024;
    let beyond = LEAVES << 21;
    for slot in 0..LEAVES {
        tables.map(slot << 21, physical, PAGE).unwrap();
    }
    let allocated = hardware.0.borrow().memory.len();
    assert_eq!(tables.map(beyond, physical, PAGE), Err(RequestError::Unsupported));
    assert_eq!(hardware.0.borrow().memory.len(), allocated);
    assert_eq!(hardware.0.borrow().ppgtt(tables.root(), beyond - (1 << 21)), local);
    tables.unmap(0, PAGE);
    tables.map(beyond, physical, PAGE).unwrap();
    assert_eq!(hardware.0.borrow().ppgtt(tables.root(), beyond), local);
}

#[test]
fn sparse_ppgtt_preflights_overlap_quota_and_invalid_ranges() {
    let hardware = reset();
    let mut tables = ppgtt::PageTables::new(8).unwrap();
    let (physical, local) = request_dma(2 * PAGE).unwrap();
    let address = 1usize << 39;
    tables.map(address, physical, PAGE).unwrap();
    let allocated = hardware.0.borrow().memory.len();
    assert_eq!(
        tables.map(address - PAGE, physical, 2 * PAGE),
        Err(RequestError::Protocol)
    );
    assert_eq!(
        tables.map(0, physical, 257 << 21),
        Err(RequestError::Unsupported)
    );
    let limit = 1usize << 48;
    for (start, size) in [
        (limit - PAGE, 2 * PAGE),
        (usize::MAX - PAGE + 1, 2 * PAGE),
        (address, PAGE + 1),
        (address + 1, PAGE),
        (address, 0),
    ] {
        assert_eq!(
            tables.map(start, physical, size),
            Err(RequestError::InvalidArgument)
        );
        tables.unmap(start, size);
    }
    assert_eq!(hardware.0.borrow().memory.len(), allocated);
    assert_eq!(hardware.0.borrow().ppgtt(tables.root(), address), local);
    tables.map(address - PAGE, physical + PAGE, PAGE).unwrap();
    tables.map(limit - PAGE, physical, PAGE).unwrap();
    assert_eq!(
        hardware.0.borrow().ppgtt(tables.root(), limit - 1),
        local + PAGE - 1
    );
    tables.unmap(0, limit);
    tables.map(address, physical, PAGE).unwrap();
}

#[test]
fn changing_sparse_addresses_do_not_exhaust_an_idle_vm() {
    let hardware = reset();
    let mut table = ppgtt::PageTables::new(8).unwrap();
    let (physical, local) = request_dma(2 * PAGE).unwrap();
    // Keep a live sibling at every level while cycling the other roots.
    let anchors = [PAGE, (1 << 21) + PAGE, (1 << 30) + PAGE];
    for address in anchors {
        table.map(address, physical, PAGE).unwrap();
    }
    for pass in 0..3 {
        for slot in 1..512 {
            let address = (slot << 39) + (pass << 30) + (pass << 21) + PAGE;
            table.map(address, physical + PAGE, PAGE).unwrap();
            assert_eq!(
                hardware.0.borrow().ppgtt(table.root(), address),
                local + PAGE
            );
            table.unmap(address, PAGE);
        }
        let model = hardware.0.borrow();
        for address in anchors {
            assert_eq!(model.ppgtt(table.root(), address), local);
        }
        assert_eq!(model.memory.len(), 2 + 4 + 3 + 2);
    }
}

#[test]
fn sparse_pressure_cannot_evict_live_or_half_bound_pages() {
    let hardware = reset();
    let mut table = ppgtt::PageTables::new(8).unwrap();
    let (physical, local) = request_dma(PAGE * 2).unwrap();
    for slot in 0..256 {
        table.map(slot << 39, physical, PAGE).unwrap();
    }
    let allocated = hardware.0.borrow().memory.len();
    assert_eq!(
        table.map(256 << 39, physical, PAGE),
        Err(RequestError::Unsupported)
    );
    table.unmap(0, PAGE);
    assert_eq!(
        table.map((257 << 39) - PAGE, physical, 2 * PAGE),
        Err(RequestError::Unsupported)
    );
    assert_eq!(hardware.0.borrow().memory.len(), allocated);
    table.map(256 << 39, physical + PAGE, PAGE).unwrap();
    assert_eq!(hardware.0.borrow().memory.len(), allocated);
    let model = hardware.0.borrow();
    for slot in 1..256 {
        assert_eq!(model.ppgtt(table.root(), slot << 39), local);
    }
    assert_eq!(model.ppgtt(table.root(), 256 << 39), local + PAGE);
    // A detached branch must be absent from its old parent.
    let root = model.local(table.root()) as *const u64;
    assert_eq!(unsafe { root.read() }, 0);
}

/// Cycle a single DMA page through distinct root entries. Live neighbors
/// occupy the final PTE at every level below the root.
#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "run optimized on an otherwise idle x86-64 host"]
fn sparse_rebind_benchmark() {
    for live in [0, 32, 255] {
        for workers in [1, 4] {
            let (median, p95, rate) = softpin_tests::measure_edits(workers, |timer| {
                let mut tables = ppgtt::PageTables::new(8).unwrap();
                let (physical, _) = request_dma(PAGE).unwrap();
                for slot in 1..=live {
                    tables.map((slot << 39) - PAGE, physical, PAGE).unwrap();
                }
                let mut slot = live;
                timer.run(|| {
                    let va = slot << 39;
                    tables.map(va, physical, PAGE).unwrap();
                    tables.unmap(va, PAGE);
                    slot = if slot == 511 { live } else { slot + 1 };
                })
            });
            std::println!("PPGTT sparse live={live} workers={workers} ns p50={median} p95={p95} pairs/s={rate}");
        }
    }
}

#[test]
fn sparse_recycling_preserves_partial_leaves_and_holes_across_mask_words() {
    let hardware = reset();
    let mut tables = ppgtt::PageTables::new(8).unwrap();
    let (physical, local) = request_dma(1024 * PAGE).unwrap();
    let base = (1usize << 39) - (1 << 21);
    let mut pages = [false; 1024];
    // Use a deterministic workload including full leaves, 64-bit mask
    // boundaries, holes, repeated releases and cross-directory collisions.
    let mut state = 0x12345678u32;
    for i in 0..1536 {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        let first = (state as usize >> 8) % 1024;
        let last = (first + 1 + ((state >> 20) as usize % 160)).min(1024);
        let span = &mut pages[first..last];
        let va = base + first * PAGE;
        let size = span.len() * PAGE;
        if i % 3 == 0 {
            tables.unmap(va, size);
            tables.unmap(va, size);
            span.fill(false);
        } else {
            let result = tables.map(va, physical + first * PAGE, size);
            if span.contains(&true) {
                assert_eq!(result, Err(RequestError::Protocol));
            } else {
                result.unwrap();
                span.fill(true);
            }
        }
        if i % 16 == 0 {
            let other = (2 + i % 510) << 39;
            tables.map(other, physical, PAGE).unwrap();
            tables.unmap(other, PAGE);
            let model = hardware.0.borrow();
            for (index, &mapped) in pages.iter().enumerate() {
                let address = base + index * PAGE;
                let mut table = tables.root();
                let mut present = true;
                for shift in [39, 30, 21, 12] {
                    let ptr = model.local(table) as *const u64;
                    let entry = unsafe { ptr.add((address >> shift) & 511).read() } as usize;
                    if entry == 0 {
                        present = false;
                        break;
                    }
                    table = entry & !4095;
                }
                assert_eq!(present, mapped);
                if mapped {
                    assert_eq!(model.local(table), local + index * PAGE);
                }
            }
        }
    }
}

/// Time CPU cache maintenance on independent WB mappings. No device
/// accesses, GPU work or vblank waits are included in these samples.
#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "optimized host scanout cache measurement"]
fn scanout_cache_benchmark() {
    for (width, height) in [(800, 600), (1920, 1080)] {
        let stride = width * 4;
        let bytes = stride * height;
        let clip = nanami_uapi::gpu::Rect { x: 32, y: 64, width: 64, height: 64 };
        for workers in [1, 4] {
            for full in [true, false] {
                let (median, p95, rate) = softpin_tests::measure_edits(workers, |timer| {
                    let mut storage = vec![0u8; bytes + 4095];
                    let base = (storage.as_mut_ptr() as usize + 4095) & !4095;
                    unsafe { core::ptr::write_bytes(base as *mut u8, 0x75, bytes) };
                    let mut color = 0u8;
                    timer.run_count(if full { 32 } else { 512 }, || {
                        color = color.wrapping_add(1);
                        for y in clip.y..clip.y + clip.height {
                            unsafe {
                                core::ptr::write_bytes((base + y*stride + clip.x*4) as *mut u8,
                                    color, clip.width*4);
                            }
                        }
                        if full {
                            host_cache::flush(base, bytes);
                        } else {
                            host_cache::flush_rect(base, stride, clip);
                        }
                    })
                });
                std::println!("scanout {width}x{height} workers={workers} full={full} p50={median} p95={p95} rate={rate}");
            }
        }
    }
}
