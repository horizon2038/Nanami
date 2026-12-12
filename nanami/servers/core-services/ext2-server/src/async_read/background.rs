//! A periodic writeback snapshot shares the device window with source reads.
use super::*;
use crate::block_cache::{BlockKind, WritebackFailure};

#[derive(Clone, Copy)]
enum Operation {
    Write { first: usize, count: usize },
    Barrier,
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
    let result = runtime.block_cache.prepare_background_write(window);
    let pending = match result {
        Ok(Some((_, 0))) => reads
            .submit_background(runtime, Operation::Barrier)
            .map(|()| true),
        Ok(Some((first, count))) => reads
            .submit_background(runtime, Operation::Write { first, count })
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

/// Pressure, freeze, and explicit sync retain their synchronous semantics.
/// Drain only the command in flight before handing the cache to that path.
pub(crate) fn settle_background(runtime: &mut Ext2Runtime) -> Result<(), RequestError> {
    if runtime.async_read.has_background_write() {
        let mut reads = core::mem::replace(&mut runtime.async_read, Reads::new());
        reads.finish_background_io(runtime, true);
        runtime.async_read = reads;
        // A source or ordinary read may have queued behind the write. Drive
        // it from dispatch, after this caller releases its synchronous scratch.
        nanami_runtime::ipc::preserve_interrupted_notification(block::BLOCK_DEVICE_READ_NOTIFICATION);
        wake();
    }
    runtime.block_cache.check_writable()
}

fn wake() {
    nanami_runtime::ipc::preserve_interrupted_notification(block::BLOCK_DEVICE_READ_NOTIFICATION);
}

impl Reads {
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
            kind: BlockKind::Data,
            flush,
            block,
            blocks,
        });
        log_request_error("[ext2-server] asynchronous writeback failed: ", error);
    }
}
