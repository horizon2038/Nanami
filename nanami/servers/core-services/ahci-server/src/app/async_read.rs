//! One outstanding asynchronous device command. Only data transfers need DMA.
use super::*;
use nanami_client::{block::*, timer};

const SLOT_TIMER: Word = 22;
const SLOT_CLIENT_NOTIFY: Word = 23;
const SLOT_IRQ: Word = 24;
const PORT_IE: usize = 0x14;
const PORT_IS_DHRS: u32 = 1;
const HBA_GHC_IE: u32 = 1 << 1;
const PCI_INTX_DISABLE: u32 = 1 << 10;
const IRQ_WATCHDOG_MS: Word = 8;
const POLL_MS: Word = 1;
const TIMEOUT_MS: Word = 5_000;

struct Job {
    ticket: Word,
    bytes: usize,
    writeback: bool,
    result: Option<Result<(), RequestError>>,
    waited_ms: Word,
}

impl Job {
    fn probe_delay(&self, irq: bool) -> Word {
        let delay = if irq {
            IRQ_WATCHDOG_MS
        } else if self.writeback {
            // Keep the first checks short. For a slow background WRITE or
            // FLUSH, double the interval up to the normal IRQ watchdog.
            self.waited_ms.clamp(POLL_MS, IRQ_WATCHDOG_MS)
        } else {
            POLL_MS
        };
        delay.min(TIMEOUT_MS - self.waited_ms)
    }
}

#[derive(Clone, Copy)]
enum Channel {
    Transfers(ClientSession),
    FlushOnly(Word),
}

impl Channel {
    fn owned_by(self, pid: Word) -> bool {
        match self {
            Self::Transfers(session) => session.owned_by(pid),
            Self::FlushOnly(owner) => owner == pid,
        }
    }

    fn open_reply(self) -> (Word, Word, Word) {
        match self {
            Self::Transfers(session) => {
                let (window, bytes, _) = session.dma_window();
                (nanami_runtime::OS_RESPONSE_OK, window, bytes)
            }
            Self::FlushOnly(_) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        }
    }
}

pub(super) struct Reads {
    pci: PciAddress,
    irq: Option<Word>,
    irq_usable: bool,
    channel: Option<Channel>,
    notification_slot: Word,
    requested_bytes: Word,
    enabled: bool,
    job: Option<Job>,
    next_ticket: Word,
    alarm: Option<(Word, Word)>,
}

impl Reads {
    pub(super) const fn new(pci: PciAddress) -> Self {
        Self {
            pci,
            irq: None,
            irq_usable: false,
            channel: None,
            notification_slot: 0,
            requested_bytes: 0,
            enabled: false,
            job: None,
            next_ticket: 1,
            alarm: None,
        }
    }

    fn open(
        &mut self,
        request: ServiceRequest,
        legacy: &ClientSession,
        runtime: &AhciRuntime,
    ) -> (Word, Word, Word) {
        let flush_only = request.arg0 == BLOCK_DEVICE_CONTROL_OPEN_ASYNC_FLUSH;
        let (bytes, slot) = if flush_only {
            if runtime.flush_command == 0
                || (!cfg!(test) && option_env!("NANAMI_AHCI_ASYNC_WRITEBACK") == Some("0"))
            {
                return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
            }
            if request.arg2 != 0 {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            }
            (0, request.arg1)
        } else if option_env!("NANAMI_AHCI_ASYNC_READ") != Some("1") && !cfg!(test) {
            return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
        } else {
            (request.arg1, request.arg2)
        };
        if !legacy.owned_by(request.identifier)
            || request.arg1 == 0
            || request.arg3 != 0
            || slot == 0
        {
            return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
        }
        if let Some(channel) = self.channel {
            if !channel.owned_by(request.identifier)
                || bytes != self.requested_bytes
                || slot != self.notification_slot
            {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            }
            return if self.enabled {
                channel.open_reply()
            } else {
                (nanami_runtime::OS_RESPONSE_FATAL, 0, 0)
            };
        }
        if nanami_client::registry::connect_timer_service(SLOT_TIMER).is_err() {
            return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
        }
        let channel = if flush_only {
            Channel::FlushOnly(request.identifier)
        } else {
            // The exported read window may use a full PRD even with a smaller
            // private command buffer.
            let available = if option_env!("NANAMI_AHCI_BULK_ASYNC_READ") == Some("1") {
                DMA_PRD_BYTES
            } else {
                runtime.dma_data_bytes
            };
            let mut window = ClientSession::EMPTY;
            if let Err(error) = session::attach_dma_memory(request, &mut window, available) {
                return (status(error), 0, 0);
            }
            Channel::Transfers(window)
        };
        self.channel = Some(channel);
        self.notification_slot = slot;
        self.requested_bytes = bytes;
        if let Err(error) = nanami_runtime::request_notification_port_copy(
            request.identifier,
            slot,
            SLOT_CLIENT_NOTIFY,
            BLOCK_DEVICE_READ_NOTIFICATION,
        ) {
            // A capability copy with an uncertain result cannot be retried.
            // Retain the binding and leave this asynchronous session disabled.
            return (status(error), 0, 0);
        }
        self.enabled = true;
        if cfg!(test) || option_env!("NANAMI_AHCI_ASYNC_IRQ") == Some("1") {
            match enable_irq(runtime, self.pci) {
                Ok(badge) => {
                    self.irq = Some(badge);
                    nanami_runtime::println!(
                        "[ahci-server] async read interrupt badge={:#x}",
                        badge
                    );
                }
                Err(error) => nanami_runtime::println!(
                    "[ahci-server] async read interrupt unavailable: {}",
                    error
                ),
            }
            self.irq_usable = self.irq.is_some();
        }
        channel.open_reply()
    }

    pub(super) fn request(
        &mut self,
        request: ServiceRequest,
        legacy: &ClientSession,
        runtime: &AhciRuntime,
    ) -> Result<Option<(Word, Word, Word)>, RequestError> {
        if request.code == BLOCK_DEVICE_REQUEST_CONTROL
            && matches!(request.arg0,
                BLOCK_DEVICE_CONTROL_OPEN_ASYNC_READ | BLOCK_DEVICE_CONTROL_OPEN_ASYNC_FLUSH)
        {
            return Ok(Some(self.open(request, legacy, runtime)));
        }
        let writeback_enabled = (cfg!(test) || matches!(self.channel, Some(Channel::FlushOnly(_)))
            || option_env!("NANAMI_AHCI_ASYNC_WRITEBACK") == Some("1"))
            && self.enabled && runtime.flush_command != 0;
        if request.code == BLOCK_DEVICE_REQUEST_CONTROL
            && request.arg0 == BLOCK_DEVICE_CONTROL_ASYNC_WRITEBACK
        {
            let supported = writeback_enabled
                && matches!(self.channel, Some(Channel::Transfers(s)) if s.owned_by(request.identifier))
                && request.arg1 == 0 && request.arg2 == 0 && request.arg3 == 0;
            let status = if supported {
                nanami_runtime::OS_RESPONSE_OK
            } else {
                nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION
            };
            return Ok(Some((status, 0, 0)));
        }
        let writeback = matches!(request.code,
            BLOCK_DEVICE_REQUEST_SUBMIT_WRITE | BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH
            | BLOCK_DEVICE_REQUEST_COLLECT_WRITEBACK);
        if !matches!(
            request.code,
            BLOCK_DEVICE_REQUEST_SUBMIT_READ | BLOCK_DEVICE_REQUEST_COLLECT_READ
        ) && !writeback {
            return Ok(None);
        }
        let authorized = self.channel.is_some_and(|channel| {
            channel.owned_by(request.identifier)
                && (matches!(channel, Channel::Transfers(_))
                    || matches!(request.code,
                        BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH | BLOCK_DEVICE_REQUEST_COLLECT_WRITEBACK))
        });
        if !self.enabled || !authorized || request.arg3 != 0
            || writeback && !writeback_enabled
        {
            return Ok(Some((nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0)));
        }
        if matches!(request.code, BLOCK_DEVICE_REQUEST_COLLECT_READ | BLOCK_DEVICE_REQUEST_COLLECT_WRITEBACK) {
            return self.collect(request, runtime, writeback).map(Some);
        }
        if self.job.is_some() {
            return Ok(Some((BLOCK_DEVICE_RESPONSE_PENDING, 0, 0)));
        }
        let Some(next_ticket) = self.next_ticket.checked_add(1) else {
            return Ok(Some((nanami_runtime::OS_RESPONSE_FATAL, 0, 0)));
        };
        let (bytes, prepared) = if request.code == BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH {
            if request.arg0 != 0 || request.arg1 != 0 || request.arg2 != 0 {
                return Ok(Some((nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0)));
            }
            (0, prepare_command(runtime, runtime.flush_command, 0, 0, 0, false))
        } else {
            let Some(Channel::Transfers(window)) = self.channel else {
                return Ok(Some((nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0)));
            };
            let (_, capacity, physical) = window.dma_window();
            let Some(bytes) = transfer_bytes(request.arg1, request.arg2, capacity, capacity) else {
                return Ok(Some((nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0)));
            };
            if request.arg2 & 1 != 0 || writeback && request.arg2 != 0 {
                return Ok(Some((nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0)));
            }
            (bytes, prepare_transfer(runtime, request.arg0, bytes, writeback, physical + request.arg2, capacity))
        };
        if let Err(error) = prepared.and_then(|()| {
            runtime.commands.begin(|| wait_ready(runtime), || self.issue(runtime))
        }) {
            if matches!(error, RequestError::Transport | RequestError::Protocol) {
                configure_port(runtime)?;
            }
            return Ok(Some((status(error), 0, 0)));
        }
        let ticket = self.next_ticket;
        self.next_ticket = next_ticket;
        self.job = Some(Job {
            ticket,
            bytes,
            writeback,
            result: None,
            waited_ms: 0,
        });
        self.advance(runtime, false)?;
        let ready = self.job.as_ref().is_some_and(|job| job.result.is_some());
        Ok(Some((
            nanami_runtime::OS_RESPONSE_OK,
            ticket,
            Word::from(ready),
        )))
    }

    fn collect(
        &mut self,
        request: ServiceRequest,
        runtime: &AhciRuntime,
        writeback: bool,
    ) -> Result<(Word, Word, Word), RequestError> {
        if request.arg1 > Word::from(writeback)
            || request.arg2 != 0
            || !self
                .job
                .as_ref()
                .is_some_and(|job| job.ticket == request.arg0 && job.writeback == writeback)
        {
            return Ok((nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0));
        }
        if request.arg1 == 0 {
            self.advance(runtime, false)?;
        } else {
            self.settle(runtime)?;
        }
        let Some(result) = self.job.as_ref().and_then(|job| job.result) else {
            return Ok((BLOCK_DEVICE_RESPONSE_PENDING, 0, 0));
        };
        let job = self.job.take().unwrap();
        Ok(match result {
            Ok(()) => (nanami_runtime::OS_RESPONSE_OK, job.bytes, 0),
            Err(error) => (status(error), 0, 0),
        })
    }

    fn issue(&self, runtime: &AhciRuntime) {
        if self.irq_usable {
            unsafe {
                mmio_write32(runtime.abar, port_offset(runtime.port, PORT_IS), u32::MAX);
                mmio_write32(runtime.abar, HBA_IS, 1 << runtime.port);
                mmio_write32(
                    runtime.abar,
                    port_offset(runtime.port, PORT_IE),
                    PORT_IS_DHRS | PORT_IS_TFES,
                );
            }
        }
        issue(runtime);
    }

    pub(super) fn woke(&mut self, runtime: &AhciRuntime, badges: Word) -> Result<(), RequestError> {
        if self.irq.is_some_and(|irq| badges & irq != 0) {
            self.advance(runtime, true)?;
            // Check CI and TFES before clearing a level-triggered source.
            // A transient completion FIS may precede CI-clear.
            unsafe {
                mmio_write32(
                    runtime.abar,
                    port_offset(runtime.port, PORT_IS),
                    PORT_IS_DHRS,
                );
                mmio_write32(runtime.abar, HBA_IS, 1 << runtime.port);
            }
            let irq = nanami_runtime::ipc::process_slot_descriptor(SLOT_IRQ);
            if nanami_runtime::ipc::interrupt_ack(irq).is_err() {
                self.disable_completion_irq(runtime);
                self.irq_usable = false;
            }
        }
        if badges & timer::TIMER_NOTIFICATION_IDENTIFIER_BIT != 0 {
            self.timer_woke(runtime)?;
        }
        Ok(())
    }

    fn disable_completion_irq(&self, runtime: &AhciRuntime) {
        if self.irq.is_some() {
            unsafe {
                mmio_write32(runtime.abar, port_offset(runtime.port, PORT_IE), 0);
                mmio_write32(runtime.abar, port_offset(runtime.port, PORT_IS), u32::MAX);
                mmio_write32(runtime.abar, HBA_IS, 1 << runtime.port);
            }
        }
    }

    fn timer_woke(&mut self, runtime: &AhciRuntime) -> Result<(), RequestError> {
        let Some((ticket, delay)) = self.alarm.take() else {
            return Ok(());
        };
        // An IRQ or a synchronous fence can finish a job before its alarm.
        // The remaining wakeup may probe a newer ticket, but must not spend
        // its timeout budget or disqualify its interrupt.
        if let Some(job) = self.job.as_mut().filter(|job| job.ticket == ticket && job.result.is_none()) {
            job.waited_ms += delay;
            if self.irq_usable && command_register(runtime, completion::Register::Issued) & 1 == 0 {
                // The device completed but the interrupt was unavailable.
                self.irq_usable = false;
            }
        }
        self.advance(runtime, true)
    }

    fn advance(&mut self, runtime: &AhciRuntime, notify: bool) -> Result<(), RequestError> {
        let Some(job) = self.job.as_ref().filter(|job| job.result.is_none()) else {
            return Ok(());
        };
        let complete = command_register(runtime, completion::Register::Issued) & 1 == 0;
        let failed = command_register(runtime, completion::Register::Status) & PORT_IS_TFES != 0;
        if failed || !complete && job.waited_ms >= TIMEOUT_MS {
            return self.finish(runtime, Err(RequestError::Transport), notify);
        }
        if complete {
            return self.finish(runtime, Ok(()), notify);
        }
        if self.alarm.is_none() {
            let delay = job.probe_delay(self.irq_usable);
            let timer_port = nanami_runtime::ipc::process_slot_descriptor(SLOT_TIMER);
            if let Err(error) = timer::timer_service_sleep_async_on_notification_milliseconds(
                timer_port,
                delay,
                nanami_runtime::PROCESS_SLOT_NOTIFICATION,
            ) {
                return self.finish(runtime, Err(error), notify);
            }
            self.alarm = Some((job.ticket, delay));
        }
        Ok(())
    }

    fn finish(
        &mut self,
        runtime: &AhciRuntime,
        result: Result<(), RequestError>,
        notify: bool,
    ) -> Result<(), RequestError> {
        self.disable_completion_irq(runtime);
        runtime.commands.complete(result.is_ok());
        if result.is_err() {
            // Even a timer failure may race DMA. Failed recovery stops the
            // service with the DMA mapping retained.
            configure_port(runtime)?;
        }
        fence(Ordering::Acquire);
        self.job.as_mut().unwrap().result = Some(result);
        if notify {
            let port = nanami_runtime::ipc::process_slot_descriptor(SLOT_CLIENT_NOTIFY);
            if let Err(error) = nanami_runtime::ipc::notification_notify(port) {
                nanami_runtime::println!("[ahci-server] async read notification failed: {}", error);
            }
        }
        Ok(())
    }

    pub(super) fn settle(&mut self, runtime: &AhciRuntime) -> Result<(), RequestError> {
        if let Some(job) = self.job.as_ref().filter(|job| job.result.is_none()) {
            self.finish(runtime, wait_command(runtime, job.bytes), true)?;
        }
        Ok(())
    }
}

fn enable_irq(runtime: &AhciRuntime, pci: PciAddress) -> Result<Word, RequestError> {
    use nanami_client::{
        device::IrqRoute,
        pci::{self, Address},
    };
    let port = nanami_runtime::ipc::process_slot_descriptor(SLOT_PCI_CONFIG);
    let address = Address::new(pci.bus, pci.device, pci.function);
    // The firmware INTx line may already belong to another PCI function.
    // Ask Alpha for a dedicated receiver when this controller supports MSI.
    // Keep PxIE masked until a real command owns the completion slot.
    unsafe { mmio_write32(runtime.abar, port_offset(runtime.port, PORT_IE), 0) };
    let msi = pci::prepare_message_interrupts(port, address)?;
    let route = if msi.is_some() {
        IrqRoute { number: nanami_runtime::IRQ_MESSAGE, level: false, low: false }
    } else {
        let route = pci::read(port, address, 0x3c, 2)?;
        let line = (route & 0xff) as Word;
        let pin = route >> 8;
        if !(1..=4).contains(&pin) || line < 3 || line == 255 {
            return Err(RequestError::Unsupported);
        }
        IrqRoute::pci(line)
    };
    let grant = nanami_runtime::request_irq_receiver(
        route, None, nanami_runtime::PROCESS_SLOT_NOTIFICATION, SLOT_IRQ,
    )?;
    let interrupt = nanami_runtime::ipc::process_slot_descriptor(SLOT_IRQ);
    nanami_runtime::ipc::interrupt_ack(interrupt)?;
    if let Some(msi) = msi {
        use nanami_client::device::{PC99_DEVICE_VECTOR_END, PC99_DEVICE_VECTOR_FIRST};
        let receiver = grant.receiver;
        if receiver.target_id >= 255
            || !(PC99_DEVICE_VECTOR_FIRST..PC99_DEVICE_VECTOR_END).contains(&receiver.receive_id)
        {
            return Err(RequestError::Protocol);
        }
        let destination = 0xfee0_0000 | ((receiver.target_id as u32) << 12);
        msi.enable_single(destination, receiver.receive_id as u16)?;
    } else {
        let command = pci::read(port, address, 4, 2)?;
        pci::write(port, address, 4, 2, command & !PCI_INTX_DISABLE)?;
    }
    unsafe {
        mmio_write32(runtime.abar, HBA_IS, 1 << runtime.port);
        mmio_write32(
            runtime.abar,
            HBA_GHC,
            mmio_read32(runtime.abar, HBA_GHC) | HBA_GHC_IE,
        );
    }
    Ok(grant.badge)
}
