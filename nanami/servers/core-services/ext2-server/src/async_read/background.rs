//! A periodic writeback snapshot shares the device window with source reads.
use super::*;
use crate::block_cache::{BlockKind, PeriodicFence, WritebackFailure};

#[derive(Clone, Copy)]
enum Operation {
    Write { first: usize, count: usize },
    Barrier,
    Periodic(PeriodicFence),
}

pub(super) struct Writeback {
    enabled: bool,
    pending: Option<(Word, Operation)>,
}

impl Writeback {
    pub(super) const fn new() -> Self {
        Self {
            enabled: false,
            pending: None,
        }
    }

    pub(super) fn enable(&mut self, port: Word) {
        self.enabled = block::block_device_async_writeback_supported(port) == Ok(true);
        if self.enabled && !cfg!(test) {
            nanami_runtime::println!("[ext2-server] asynchronous data writeback enabled");
        }
    }

    pub(super) fn open_flush(&mut self, port: Word) {
        match block::block_device_open_async_flush(port, nanami_runtime::PROCESS_SLOT_NOTIFICATION) {
            Ok(()) => {
                self.enabled = true;
                if !cfg!(test) {
                    nanami_runtime::println!("[ext2-server] asynchronous FLUSH enabled");
                }
            }
            Err(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION | OS_RESPONSE_INVALID_ARGUMENT))
            | Err(RequestError::Unsupported) => {}
            // Registration may have succeeded at the provider. Do not open
            // a second session. No disk command has been issued yet.
            Err(error) => log_request_error("[ext2-server] async FLUSH registration: ", error),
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
    let result = if reads.window != 0 && super::writeback::file_sync_enabled() {
        // A queued read has not acquired this window. The next DMA command
        // owns its bytes until the corresponding device fence.
        let window =
            unsafe { core::slice::from_raw_parts_mut(reads.window as *mut u8, reads.capacity) };
        runtime.block_cache.prepare_background_write(window)
    } else {
        Ok(None)
    };
    let pending = match result {
        Ok(Some((_, 0))) => reads
            .submit_background(runtime, Operation::Barrier)
            .map(|()| true),
        Ok(Some((first, count))) => reads
            .submit_background(runtime, Operation::Write { first, count })
            .map(|()| true),
        Ok(None) if periodic_barriers() && runtime.block_cache.is_dirty() =>
            reads.submit_periodic(runtime, BlockKind::Data).map(|()| true),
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

/// Only an overwrite of this generation's unsent metadata needs a fence.
/// Submitted bytes are already owned by the device. Other writes either
/// invalidate their data mark or belong entirely to the next generation.
pub(crate) fn before_store(
    runtime: &mut Ext2Runtime, block: usize, count: usize,
) -> Result<(), RequestError> {
    if periodic_barriers() && matches!(
        runtime.async_read.background.pending,
        Some((_, Operation::Periodic(PeriodicFence { follow: true, .. })))
    ) && runtime.block_cache.overlaps_pending_metadata(block, count) {
        drain(runtime, false)?;
    }
    Ok(())
}

/// Pressure, freeze, range submission and explicit sync require the last
/// fence too. Each pass belongs to one snapshot, so draining is bounded.
pub(crate) fn settle_background(runtime: &mut Ext2Runtime) -> Result<(), RequestError> {
    drain(runtime, true)
}

fn drain(runtime: &mut Ext2Runtime, through_final: bool) -> Result<(), RequestError> {
    if runtime.async_read.has_background_write() {
        let mut reads = core::mem::replace(&mut runtime.async_read, Reads::new());
        reads.finish_background_io(runtime, true);
        if through_final && reads.has_background_write() {
            reads.finish_background_io(runtime, true);
        }
        runtime.async_read = reads;
        // Resume queued reads only after this caller releases its scratch.
        wake();
    }
    runtime.block_cache.check_writable()
}

fn wake() {
    nanami_runtime::ipc::preserve_interrupted_notification(block::BLOCK_DEVICE_READ_NOTIFICATION);
}

impl Reads {
    fn submit_periodic(
        &mut self,
        runtime: &mut Ext2Runtime,
        first: BlockKind,
    ) -> Result<(), RequestError> {
        // The synchronous WRITE path owns the normal scratch. FLUSH carries
        // no data and uses a ticket on the separate asynchronous session.
        let scratch = unsafe {
            core::slice::from_raw_parts_mut(runtime.block_shm as *mut u8, runtime.block_shm_size)
        };
        if let Some(fence) = runtime.block_cache.submit_periodic(
            runtime.block_port, scratch, runtime.device_blocks_per_block, first,
        )? {
            self.submit_background(runtime, Operation::Periodic(fence))?;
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
            Operation::Barrier | Operation::Periodic(_) => block::block_device_submit_flush(runtime.block_port),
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
            Operation::Barrier | Operation::Periodic(_) => 0,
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
                if wait {
                    runtime.block_cache.finish_background_write(false);
                } else {
                    // The matching completion releases the DMA window for the
                    // next physical extent from the same bounded selection.
                    let window = unsafe {
                        core::slice::from_raw_parts_mut(self.window as *mut u8, self.capacity)
                    };
                    let (first, count) = runtime
                        .block_cache
                        .stage_background_run(window, first + count);
                    let operation = if count == 0 {
                        Operation::Barrier
                    } else {
                        Operation::Write { first, count }
                    };
                    let _ = self.submit_background(runtime, operation);
                }
            }
            Operation::Barrier => runtime.block_cache.finish_background_write(true),
            Operation::Periodic(fence) => {
                runtime.block_cache.finish_background_write(true);
                if fence.follow {
                    if let Err(error) = self.submit_periodic(runtime, BlockKind::Metadata) {
                        // Both submission paths retain the failure in the cache.
                        log_request_error("[ext2-server] metadata writeback failed: ", error);
                    }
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
            Operation::Barrier | Operation::Periodic(_) => (true, 0, 0),
        };
        runtime.block_cache.fail_background_write(WritebackFailure {
            error,
            kind: match operation {
                Operation::Periodic(fence) => fence.kind,
                _ => BlockKind::Data,
            },
            flush,
            block,
            blocks,
        });
        log_request_error("[ext2-server] asynchronous writeback failed: ", error);
    }
}
