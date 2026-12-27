//! Private Broadwell and Gen9 Core render context state. PRM Volumes 2 and 6.
//! See also i915 v6.12 intel_lrc, intel_workarounds and gen8_engine_cs.
extern crate alloc;
#[path = "render/state.rs"]
mod state;

use super::PAGE;
use crate::{blt::commands::{MI_ARB_DISABLE, MI_ARB_ENABLE}, ppgtt::PageTables, topology::{Topology, Platform}};
use alloc::{boxed::Box, rc::{Rc, Weak}, vec::Vec};
use nanami_runtime::{RequestError, Word};
use nanami_uapi::{gpu::{renderer::ClientUsage, venus}, intel_graphics::Generation};

// One unexported boot producer, then the native and DRM clients. Never
// select a saved context by the numeric handle supplied in a request.
const CLIENTS: usize = 1 + venus::NATIVE_CONTEXTS + venus::RENDER_CONTEXTS;
const CACHE_LINE: usize = 64;
const PIPE_CONTROL: u32 = 0x7a00_0004;
const CS_STALL: u32 = 1 << 20;
const DC_FLUSH: u32 = 1 << 5;
const RT_FLUSH: u32 = 1 << 12;
const DEPTH_FLUSH: u32 = 1;
const FLUSH_ENABLE: u32 = 1 << 7;
const POST_SYNC: u32 = 1 << 14;
const GGTT: u32 = 1 << 24;
const TLB_INVALIDATE: u32 = 1 << 18;
const INVALIDATE_READS: u32 = (1 << 11) | (1 << 10) | (1 << 4) | (1 << 3) | (1 << 2);
const MI_LOAD_REGISTER_IMM: u32 = 0x22 << 23;
const MI_BATCH_BUFFER_START_GGTT: u32 = (0x31 << 23) | 1;
const MI_BATCH_BUFFER_START_PPGTT: u32 = MI_BATCH_BUFFER_START_GGTT | (1 << 8);
const MI_USER_INTERRUPT: u32 = 0x02 << 23;

pub struct Commands {
    words: [u32; 96],
    used: usize,
}

impl Default for Commands { fn default() -> Self { Self { words: [0; 96], used: 0 } } }

impl Commands {
    fn push(&mut self, words: &[u32]) {
        let end = self.used + words.len();
        self.words[self.used..end].copy_from_slice(words);
        self.used = end;
    }

    fn pipe(&mut self, bits: u32, dest: u32, value: u32) {
        self.push(&[PIPE_CONTROL, bits, dest, 0, value, 0]);
    }

    fn registers(&mut self, pairs: &[(u32, u32)]) {
        // A NOOP before MI_LOAD_REGISTER_IMM also keeps the packet even.
        self.push(&[0, MI_LOAD_REGISTER_IMM | (pairs.len() as u32 * 2 - 1)]);
        for &(reg, value) in pairs {
            self.push(&[reg, value]);
        }
    }

    pub fn words(&self, interrupt: bool) -> &[u32] {
        let end = if interrupt { self.used } else { self.used - 2 };
        &self.words[..end]
    }
}

const fn masked(mask: u32, value: u32) -> u32 {
    (mask << 16) | (value & mask)
}

const fn set(bits: u32) -> u32 {
    masked(bits, bits)
}

pub struct Policy {
    pub power: u32,
    timestamp_hz: u32,
    pub(super) platform: Platform,
    multi_slice: bool,
    early_kbl: bool,
    iz_hash: u32,
}

impl Policy {
    pub fn new(topology: &Topology) -> Result<Self, RequestError> {
        let platform = topology.platform;
        if topology.revision == u8::MAX {
            return Err(RequestError::Unsupported);
        }
        let mut iz_hash = 0;
        if platform == Platform::Gen9(Generation::Skylake) {
            for (slice, masks) in topology.eu_masks().chunks_exact(4).enumerate() {
                let mut reduced = masks.iter().enumerate().filter(|(_, mask)| mask.count_ones() == 7);
                if let Some((index, _)) = reduced.next() {
                    if reduced.next().is_none() {
                        iz_hash |= (3 - index as u32) << (2 * slice);
                    }
                }
            }
        }
        Ok(Self {
            platform,
            timestamp_hz: topology.timestamp_hz,
            multi_slice: topology.slices().count_ones() > 1,
            early_kbl: topology.early_kaby_lake(),
            power: topology.power_request(),
            iz_hash,
        })
    }

    pub fn broadwell(&self) -> bool {
        self.platform == Platform::Broadwell
    }

    pub fn context_bytes(&self) -> Word {
        context_bytes(self.platform)
    }

    // Initial context register state. Masked writes preserve all unrelated
    // firmware/default bits.
    fn initialize(&self, out: &mut Commands) {
        out.pipe(CS_STALL | DC_FLUSH, 0, 0);
        if self.broadwell() {
            // The GT3-only SLM workaround follows the slice inventory
            // checked against the PCI bin during firmware retirement.
            let slm = if self.multi_slice { 1 << 14 } else { 0 };
            out.registers(&[
                (0x20c0, set(1 << 7)), // instruction ordering
                (0x209c, set(1 << 14)), // asynchronous flip performance mode
                (0x7000, masked(1 << 2, 0)), // hierarchical Z RAW stall
                (0x7004, set(1 << 6)), // 4x4 STC
                (0x7008, masked((1 << 9) | (1 << 7), 1 << 9)), // WIZ 16x4
                (0x7300, set(slm | (1 << 11) | (1 << 5) | (1 << 4))), // HDC
                (0xe184, set(1 << 1)), // sampler power bypass
                (0xe4f0, set((1 << 8) | (1 << 5))), // instruction shootdown, stall DOP
                (0xe4f4, set(1)), // DOP clock gating
            ]);
        } else {
            self.initialize_gen9(out);
        }
        out.pipe(CS_STALL | DC_FLUSH, 0, 0);
    }

    fn initialize_gen9(&self, out: &mut Commands) {
        let sbe = self.platform != Platform::Gen9(Generation::Skylake);
        let replay = if sbe && !self.early_kbl { 1 << 8 } else { 0 };
        out.registers(&[
            (0x2580, masked(7, 1 << 2)), // command-level GPGPU preemption
            (0x7004, set((1 << 6) | (1 << 1))), // STC and partial resolve
            (0x7014, set((1 << 13) | replay)), // PBE hash, SBE replay
            (0x7300, set((1 << 15) | (1 << 5) | (1 << 4))), // HDC noncoherent context save
            (0xe180, set(1 << 13)), // ST unit power optimization
            (0xe184, set(1 << 1)), // sampler power bypass
            (0xe188, masked(1 << 3, 0)), // CCS TLB prefetch
            (0xe194, set((1 << 8) | (1 << 4) | (1 << 2))), // sampler hash, YV12, preemption
            (0xe4f0, set((1 << 15) | (1 << 8))), // flow control, partial instruction shootdown
        ]);
        if sbe {
            out.registers(&[(0xe100, set(1 << 4))]); // SBE cache dispatch port sharing
        }
        if self.iz_hash != 0 {
            out.registers(&[(0x7008, masked(0x3f, self.iz_hash))]);
        }
    }
}

/// Dedicated GGTT scratch and indirect batch, neither mapped in the
/// producer's PPGTT. The indirect batch length counts whole cache lines.
fn indirect(scratch: u32, broadwell: bool) -> Commands {
    const L3SQCREG4: u32 = 0xb118;
    const STORE_GLOBAL: u32 = (0x24 << 23) | (1 << 22) | 2;
    const LOAD_GLOBAL: u32 = (0x29 << 23) | (1 << 22) | 2;
    const FLUSH_L3: u32 = 1 << 27;
    const STORE_DATA_INDEX: u32 = 1 << 21;
    const PPHWSP_SCRATCH: u32 = 0x34 * 4;
    let mut out = Commands::default();
    out.push(&[MI_ARB_DISABLE]);
    // Flush coherent L3 lines across context switches and restore L3SQCREG4.
    out.push(&[STORE_GLOBAL, L3SQCREG4, scratch, 0]);
    out.registers(&[(L3SQCREG4, 0x4040_0000 | (1 << 21))]);
    out.pipe(CS_STALL | DC_FLUSH, 0, 0);
    out.push(&[LOAD_GLOBAL, L3SQCREG4, scratch, 0]);
    // Clear shared local memory, addressing the private per-process HWSP.
    out.pipe(FLUSH_L3 | CS_STALL | POST_SYNC | STORE_DATA_INDEX, PPHWSP_SCRATCH, 0);
    if !broadwell {
        out.registers(&[
            (0x7014, masked(1 << 12, 0)), // gather at set shader
            (0x2088, set(1 << 1)), // CL provoking vertex
            (0x2090, set(1 << 12)), // SF provoking vertex
        ]);
    }
    out.push(&[MI_ARB_ENABLE]);
    // Context hardware consumes the exact cacheline count, with NOOP
    // padding. MI_BATCH_BUFFER_END is not valid for this batch.
    out.used = out.used.next_multiple_of(CACHE_LINE / 4);
    out
}

// CTX_TIMESTAMP follows RING_CTX_TIMESTAMP in the saved LRI image.
// The GPU maintains it across saves and restores. No MMIO reads or
// timestamp packets need to be inserted into application command streams.
const CTX_TIMESTAMP: Word = 0x23;

#[derive(Default, Clone, Copy)]
struct Runtime {
    last: u32,
    ticks: u64,
    completed: u32,
    samples: u32,
}

impl Runtime {
    fn retire(&mut self, stamp: u32) {
        self.completed = self.completed.saturating_add(1);
        // As in i915 lrc_update_runtime, permit wrap but reject a
        // backwards step. Always rebase so a bad sample is localized.
        let delta = stamp.wrapping_sub(self.last);
        self.last = stamp;
        if delta != 0 && delta <= i32::MAX as u32 {
            self.ticks = self.ticks.saturating_add(u64::from(delta));
            self.samples = self.samples.saturating_add(1);
        }
    }

    fn usage(self, hz: u32) -> ClientUsage {
        // Convert the sum once on query, retaining fractions across jobs.
        let ns = (u128::from(self.ticks) * 1_000_000_000).div_ceil(u128::from(hz));
        ClientUsage {
            completed: self.completed,
            samples: self.samples,
            engine_ns: ns.min(u128::from(u64::MAX)) as u64,
        }
    }
}

pub struct Bank {
    memory: Word,
    policy: Policy,
    null_state: u32,
    indirect: u32,
    scratch: u32,
    owners: [Weak<()>; CLIENTS],
    runtimes: [Runtime; CLIENTS],
    initial_stamp: u32,
    // The queue holds the active PPGTT. Inactive slots retain their own
    // sparse tables and can reuse empty page table storage after teardown.
    inactive: [Option<Box<PageTables>>; CLIENTS],
    current: usize,
    initial: Vec<u8>,
}

// In 48-bit addressing mode the two PDP0 register values hold the
// PML4 physical address. See i915 intel_lrc_reg.h ASSIGN_CTX_PML4.
pub(super) fn write_root(regs: &mut [u32], root: Word) {
    regs[0x31] = (root >> 32) as u32;
    regs[0x33] = root as u32;
}

fn context_bytes(platform: Platform) -> Word {
    match platform {
        Platform::Broadwell => 20 * PAGE,
        Platform::Gen9(_) => 22 * PAGE,
    }
}

impl Bank {
    // The first context, shared ring and global HWSP keep the same
    // addresses throughout. One additional page contains the indirect
    // commands and reserved scratch. A second holds the boot-only 3D
    // defaults. All other contexts follow these two private pages.
    pub fn bytes(policy: &Policy) -> usize {
        Self::required(policy.platform)
    }

    /// Also available before taking forcewake or reading any GT fuses.
    pub fn required(platform: Platform) -> usize {
        4 * PAGE + CLIENTS * context_bytes(platform)
    }

    pub fn broadwell(&self) -> bool {
        self.policy.broadwell()
    }

    /// # Safety
    /// `memory` must exclusively cover the pinned GGTT range at `gpu`
    /// for the lifetime of the queue, at least `Self::bytes(&policy)`
    /// including all contexts, ring and HWSP. Submit only after the
    /// prior context was completely retired.
    pub unsafe fn new(policy: Policy, memory: Word, gpu: Word) -> Self {
        let offset = policy.context_bytes() + 2 * PAGE;
        let start = (gpu + offset) as u32;
        let scratch = start + PAGE as u32 - CACHE_LINE as u32;
        let batch = indirect(scratch, policy.broadwell());
        let bytes = batch.used * 4;
        assert!(bytes <= PAGE - CACHE_LINE);
        // SAFETY: caller owns a zero-filled DMA arena with the size
        // above and has not yet published the context.
        unsafe {
            core::ptr::copy_nonoverlapping(batch.words.as_ptr(), (memory + offset) as *mut u32, batch.used);
        }
        crate::cache::flush(memory + offset, bytes);
        let state = memory + offset + PAGE;
        let null_state = start + PAGE as u32;
        // SAFETY: the GGTT-only page is in this bank's exclusive arena.
        let data = unsafe { core::slice::from_raw_parts_mut(state as *mut u32, PAGE / 4) };
        state::initialize(data, null_state, policy.broadwell());
        crate::cache::flush(state, PAGE);
        Self {
            memory,
            policy,
            null_state,
            indirect: start | (bytes / CACHE_LINE) as u32,
            scratch: scratch + 8,
            owners: core::array::from_fn(|_| Weak::new()),
            runtimes: [Runtime::default(); CLIENTS],
            initial_stamp: 0,
            inactive: core::array::from_fn(|_| None),
            current: 0,
            initial: Vec::new(),
        }
    }

    pub fn offset(&self) -> usize {
        if self.current == 0 { 0 } else { self.current * self.policy.context_bytes() + 4 * PAGE }
    }

    pub fn setup(&self) -> (u32, u32) {
        (self.policy.power, self.indirect)
    }

    pub fn selected(&self, owner: &Rc<()>) -> bool {
        self.owners[self.current].as_ptr() == Rc::as_ptr(owner)
    }

    pub fn usage(&self, owner: &Rc<()>) -> ClientUsage {
        self.owners.iter().position(|entry| entry.as_ptr() == Rc::as_ptr(owner))
            .map(|index| self.runtimes[index].usage(self.policy.timestamp_hz))
            .unwrap_or_default()
    }

    /// Only the first, trusted MI job can bootstrap the initial image.
    /// Every later producer starts from this snapshot or its own saved
    /// hardware state. Never inherit a previous session's final context.
    pub fn select(&mut self, owner: &Rc<()>, tables: &mut Box<PageTables>) -> Result<(), RequestError> {
        if self.selected(owner) {
            return Ok(());
        }
        let key = Rc::downgrade(owner);
        let existing = self.owners.iter().position(|wk| wk.ptr_eq(&key));
        let index = existing.or_else(|| self.owners.iter().position(|wk| wk.strong_count() == 0))
            .ok_or(RequestError::Unsupported)?;
        // Reassign a retired slot only after its last mappings have gone.
        // A failed allocation or validation must leave the old VM selected.
        if index != self.current {
            if self.initial.is_empty() {
                return Err(RequestError::Protocol);
            }
            if existing.is_none() && self.inactive[index].as_ref().is_some_and(|vm| !vm.vacant()) {
                return Err(RequestError::Protocol);
            }
            let next = match self.inactive[index].take() {
                Some(vm) => vm,
                None => Box::new(tables.sibling()?),
            };
            self.inactive[self.current] = Some(core::mem::replace(tables, next));
            self.current = index;
        } else if !tables.vacant() {
            return Err(RequestError::Protocol);
        }
        if existing.is_some() {
            return Ok(());
        }
        if !self.initial.is_empty() {
            let target = self.memory + self.offset();
            // SAFETY: each slot is a disjoint GGTT-only allocation.
            unsafe {
                core::ptr::copy_nonoverlapping(self.initial.as_ptr(), target as *mut u8, self.initial.len());
                let regs = core::slice::from_raw_parts_mut((target + PAGE) as *mut u32, PAGE / 4);
                write_root(regs, tables.root());
            }
            crate::cache::flush(target, self.initial.len());
        }
        self.runtimes[self.current] = Runtime { last: self.initial_stamp, ..Runtime::default() };
        self.owners[self.current] = key;
        Ok(())
    }

    pub fn restore(&self) -> bool { !self.initial.is_empty() }

    pub fn retired(&mut self) {
        let source = self.memory + self.offset();
        let address = source + PAGE + CTX_TIMESTAMP * 4;
        crate::cache::flush(address, 4);
        // SAFETY: context-complete, breadcrumb and idle have all been
        // confirmed. The 32-bit counter belongs to this slot's state page.
        let stamp = unsafe { core::ptr::read_volatile(address as *const u32) };
        self.runtimes[self.current].retire(stamp);
        if !self.initial.is_empty() { return; }
        self.initial_stamp = stamp;
        let bytes = self.policy.context_bytes();
        crate::cache::flush(source, bytes);
        // SAFETY: only called after context-complete, breadcrumb and idle.
        let state = unsafe { core::slice::from_raw_parts(source as *const u8, bytes) };
        self.initial.extend_from_slice(state);
    }

    pub fn commands(&self, batch: Word, fence: Word, id: u32) -> Commands {
        let mut out = Commands::default();
        // Broadwell cannot preempt GPGPU safely. The indirect context
        // batch ends with arbitration enabled, so mask it again for the
        // ring batch and restore it before allowing a context switch.
        // See gen8_emit_bb_start_noarb and WaDisableCtxRestoreArbitration.
        out.push(&[if self.broadwell() { MI_ARB_DISABLE } else { MI_ARB_ENABLE }]);
        // PPGTT bindings may change between any two batches. Gen9 needs
        // a null PIPE_CONTROL ahead of a vertex fetch cache invalidate.
        if !self.policy.broadwell() {
            out.pipe(0, 0, 0);
        }
        if self.policy.early_kbl {
            out.pipe(DC_FLUSH, 0, 0);
        }
        out.pipe(CS_STALL | TLB_INVALIDATE | INVALIDATE_READS | POST_SYNC | GGTT, self.scratch, 0);
        if self.policy.early_kbl {
            out.pipe(CS_STALL, 0, 0);
        }
        if !self.restore() {
            self.policy.initialize(&mut out);
            // The only privileged batch is driver-built and entirely
            // separate from all PPGTT memory. Run it once, before the
            // first trusted MI store and the hardware snapshot.
            out.push(&[MI_BATCH_BUFFER_START_GGTT, self.null_state, 0, 0]);
        }
        out.push(&[MI_BATCH_BUFFER_START_PPGTT, batch as u32, (batch >> 32) as u32]);
        // Keep the write separate from the stalled cache flush. Combining
        // them breaks concurrent BLT on Kaby Lake (i915
        // gen8_emit_fini_breadcrumb_rcs). Retire translations before the
        // private ring publishes the GGTT completion to the CPU.
        out.pipe(CS_STALL | TLB_INVALIDATE | DC_FLUSH | RT_FLUSH | DEPTH_FLUSH, 0, 0);
        out.pipe(CS_STALL | FLUSH_ENABLE | POST_SYNC | GGTT, fence as u32, id);
        if self.broadwell() {
            // The polling path omits only the final interrupt pair.
            out.push(&[MI_ARB_ENABLE, 0]);
        }
        out.push(&[MI_USER_INTERRUPT, 0]);
        out
    }
}
