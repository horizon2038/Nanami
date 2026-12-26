//! Boot-only Gen9 render command streamer test. The driver generates a
//! private MI batch. No client-supplied commands or memory are accepted.
use crate::{
    blt,
    execlist::{Queue, Streamer},
    gen9::{Registers, PAGE_BYTES},
    topology::Topology,
};
use nanami_runtime::{RequestError, Word};

const MI_BATCH_BUFFER_START_PPGTT: u32 = (0x31 << 23) | (1 << 8) | 1;
const MI_STORE_DATA_IMM: u32 = (0x20 << 23) | 2;
const MI_BATCH_BUFFER_END: u32 = 0x0a << 23;
const PIPE_CONTROL: u32 = 0x7a00_0004;
const CS_STALL: u32 = 1 << 20;
const DC_FLUSH: u32 = 1 << 5;
const POST_SYNC_IMMEDIATE: u32 = 1 << 14;
const GLOBAL_GTT: u32 = 1 << 24;
const FIRST: u32 = 0x9bd6_e128;
const LAST: u32 = !FIRST;

/// Require the same GT1/GT2 inventory and full retirement as the boot
/// handoff. The live blitter owns the GT/render forcewake references.
pub fn probe(
    regs: &mut impl Registers,
    entries: Word,
    timer: Word,
    topology: &Topology,
    owner: &blt::Engine,
) -> Result<(), RequestError> {
    let policy = owner.render_policy(regs)?;
    let base = Streamer::Render.base();
    if topology.slices != 1
        || regs.read(base + 0x3c) & 1 != 0
        || regs.read(base + 0xd0) & 7 != 0
        || regs.read(0x941c) != 0
    {
        return Err(RequestError::Unsupported);
    }
    let mut queue = Queue::new(regs, Streamer::Render, entries, timer, policy)?;
    let offset = queue.scratch_offset();
    let batch = queue.gpu + offset;
    let dest = batch + PAGE_BYTES;
    let local = queue.memory + offset;
    // PPGTT maps just the batch and a zero-filled output page. Write
    // both boundaries so a partial or misdirected store cannot pass.
    let commands = [
        MI_STORE_DATA_IMM,
        dest as u32,
        0,
        FIRST,
        MI_STORE_DATA_IMM,
        (dest + PAGE_BYTES - 4) as u32,
        0,
        LAST,
        MI_BATCH_BUFFER_END,
        0,
    ];
    // SAFETY: the CPU exclusively owns both scratch pages before ELSP.
    unsafe {
        core::ptr::copy_nonoverlapping(commands.as_ptr(), local as *mut u32, commands.len());
    }
    crate::cache::flush(local, core::mem::size_of_val(&commands));
    // Only the ring writes the GGTT completion fence. A MI store in
    // the batch alone cannot retire the context.
    let words = [
        blt::commands::MI_ARB_ENABLE,
        MI_BATCH_BUFFER_START_PPGTT,
        batch as u32,
        0,
        PIPE_CONTROL,
        CS_STALL | DC_FLUSH | POST_SYNC_IMMEDIATE | GLOBAL_GTT,
        queue.fence() as u32,
        0,
        queue.next_id(),
        0,
    ];
    if let Err(error) = queue.submit(regs, &words) {
        let reset = Streamer::Render.reset(regs, timer);
        nanami_runtime::println!("[intel-graphics] RCS timeout reset={:?}", reset);
        return Err(error);
    }
    let output = local + PAGE_BYTES;
    crate::cache::flush(output, PAGE_BYTES);
    // SAFETY: both completion records and engine idle have been observed.
    for index in 0..PAGE_BYTES / 4 {
        let expected = if index == 0 {
            FIRST
        } else if index == PAGE_BYTES / 4 - 1 {
            LAST
        } else {
            0
        };
        if unsafe { core::ptr::read_volatile((output as *const u32).add(index)) } != expected {
            return Err(RequestError::Protocol);
        }
    }
    Ok(())
}
