//! A periodic writeback snapshot shares the device window with source reads.
use super::*;
use crate::block_cache::{BlockKind, WritebackFailure};

#[derive(Clone, Copy)]
enum Operation {
    Write { first: usize, count: usize },
    Barrier,
}

impl Operation {
    fn from_run((first, count): (usize, usize)) -> Self {
        if count == 0 {
            Self::Barrier
        } else {
            Self::Write { first, count }
        }
    }
}

pub(super) struct Writeback {
    // None for independent overwrites, which may be superseded during DMA.
    ordered: Option<BlockKind>,
    enabled: bool,
    pending: Option<(Word, Operation)>,
}

impl Writeback {
    pub(super) const fn new() -> Self {
        Self {
            enabled: false,
            ordered: None,
            pending: None,
        }
    }

    pub(super) fn enable(&mut self, port: Word) {
        self.enabled = block::block_device_async_writeback_supported(port) == Ok(true);
        if self.enabled && !cfg!(test) {
            nanami_runtime::println!("[ext2-server] asynchronous data writeback enabled");
        }
    }

    pub(super) fn active(&self) -> bool {
        self.pending.is_some()
    }
}

pub(crate) fn periodic_writeback(runtime: &mut Ext2Runtime) -> Result<(), RequestError> {
    if !runtime.async_read.background.enabled || runtime.async_read.failed {
        return flush_blocks(runtime);
    }
    if runtime.async_read.has_background_write() {
        // A coalesced or lost interrupt must not strand an accepted job.
        completed(runtime);
        return crate::writeback::after_request(runtime);
    }
    if runtime
        .async_read
        .jobs
        .iter()
        .flatten()
        .any(|job| job.result.is_none())
    {
        return crate::writeback::after_request(runtime);
    }
    runtime.block_cache.check_writable()?;
    let mut reads = core::mem::replace(&mut runtime.async_read, Reads::new());
    // Holds the only writable reference until a matching device fence. A
    // queued source read owns its request but has not used this window yet.
    let window =
        unsafe { core::slice::from_raw_parts_mut(reads.window as *mut u8, reads.capacity) };
    let pending = match runtime.block_cache.prepare_background_write(window) {
        Ok(Some(run)) => reads
            .submit_background(runtime, Operation::from_run(run))
            .map(|()| true),
        Ok(None) if ordered_writeback() && runtime.block_cache.is_dirty() => reads
            .start_ordered_pass(runtime, BlockKind::Data)
            .map(|()| true),
        Ok(None) => Ok(false),
        Err(error) => Err(error),
    };
    runtime.async_read = reads;
    if pending? {
        // Keep one timer while dirty state remains, including while a device
        // fence is outstanding. The notification usually completes it first.
        crate::writeback::after_request(runtime)
    } else {
        flush_blocks(runtime)
    }
}

/// Before storing new bytes or submitting a range, finish any ordered pass.
/// Ordinary independent overwrites keep their per-entry invalidation rules.
pub(crate) fn settle_ordered(runtime: &mut Ext2Runtime) -> Result<(), RequestError> {
    if ordered_writeback() && runtime.async_read.background.ordered.is_some() {
        settle_background(runtime)?;
    }
    Ok(())
}

/// Pressure, freeze, and explicit sync drain the outstanding command.
/// Ordered snapshots continue through the final metadata barrier.
pub(crate) fn settle_background(runtime: &mut Ext2Runtime) -> Result<(), RequestError> {
    if runtime.async_read.has_background_write() {
        let mut reads = core::mem::replace(&mut runtime.async_read, Reads::new());
        while reads.has_background_write() {
            reads.finish_background_io(runtime, true);
        }
        runtime.async_read = reads;
        // A source or ordinary read may have queued behind the write. Drive
        // it from dispatch, after this caller releases its synchronous scratch.
        wake();
    }
    runtime.block_cache.check_writable()
}

fn wake() {
    nanami_runtime::ipc::preserve_interrupted_notification(block::BLOCK_DEVICE_READ_NOTIFICATION);
}

impl Reads {
    fn start_ordered_pass(
        &mut self,
        runtime: &mut Ext2Runtime,
        first: BlockKind,
    ) -> Result<(), RequestError> {
        // No other command owns the window. The metadata pass starts only
        // after all data has reached its durability barrier, or there is none.
        let window =
            unsafe { core::slice::from_raw_parts_mut(self.window as *mut u8, self.capacity) };
        for kind in [BlockKind::Data, BlockKind::Metadata] {
            if kind == BlockKind::Data && first == BlockKind::Metadata {
                continue;
            }
            if let Some(run) = runtime.block_cache.prepare_ordered_pass(window, kind) {
                self.background.ordered = Some(kind);
                return self.submit_background(runtime, Operation::from_run(run));
            }
        }
        Ok(())
    }

    fn submit_background(
        &mut self,
        runtime: &mut Ext2Runtime,
        operation: Operation,
    ) -> Result<(), RequestError> {
        let submitted = match operation {
            Operation::Write { first, count } => {
                let ratio = runtime.device_blocks_per_block;
                block::block_device_submit_write(runtime.block_port, first * ratio, count * ratio)
            }
            Operation::Barrier => block::block_device_submit_flush(runtime.block_port),
        };
        match submitted {
            Ok((ticket, ready)) => {
                self.background.pending = Some((ticket, operation));
                if ready {
                    wake();
                }
                Ok(())
            }
            Err(error) => {
                self.fail_background(runtime, operation, error);
                Err(error)
            }
        }
    }

    pub(super) fn finish_background_io(&mut self, runtime: &mut Ext2Runtime, wait: bool) {
        let Some((ticket, operation)) = self.background.pending else {
            return;
        };
        let expected = match operation {
            Operation::Write { count, .. } => count * runtime.block_size,
            Operation::Barrier => 0,
        };
        let collected = block::block_device_collect_writeback(runtime.block_port, ticket, wait);
        if collected == Ok(None) && !wait {
            return;
        }
        self.background.pending = None;
        if collected != Ok(Some(expected)) {
            self.fail_background(
                runtime,
                operation,
                collected.err().unwrap_or(RequestError::Protocol),
            );
            return;
        }
        match operation {
            Operation::Write { first, count } => {
                runtime.block_cache.complete_background_write(first, count);
                if wait && self.background.ordered.is_none() {
                    runtime.block_cache.finish_background_write(false);
                } else {
                    // The matching completion releases the DMA window for the
                    // next physical extent from the same bounded selection.
                    let window = unsafe {
                        core::slice::from_raw_parts_mut(self.window as *mut u8, self.capacity)
                    };
                    let run = runtime
                        .block_cache
                        .stage_background_run(window, first + count);
                    let _ = self.submit_background(runtime, Operation::from_run(run));
                }
            }
            Operation::Barrier => {
                runtime.block_cache.finish_background_write(true);
                if self.background.ordered.take() == Some(BlockKind::Data)
                    && runtime.block_cache.is_dirty()
                {
                    let _ = self.start_ordered_pass(runtime, BlockKind::Metadata);
                }
            }
        }
    }

    fn fail_background(
        &mut self,
        runtime: &mut Ext2Runtime,
        operation: Operation,
        error: RequestError,
    ) {
        // No completion proof. Never submit using the same window again,
        // and keep dirty bytes available for readers and error reporting.
        self.failed = true;
        let (flush, block, blocks) = match operation {
            Operation::Write { first, count } => (false, first, count),
            Operation::Barrier => (true, 0, 0),
        };
        runtime.block_cache.fail_background_write(WritebackFailure {
            error,
            kind: self.background.ordered.take().unwrap_or(BlockKind::Data),
            flush,
            block,
            blocks,
        });
        log_request_error("[ext2-server] asynchronous writeback failed: ", error);
    }
}
