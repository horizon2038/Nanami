//! One conventional MSI on the owned pc99 graphics function. No INTx
//! fallback. Notification and interrupt are private to the render queue.
use crate::rcs::Message;
use nanami_client::{device::message::Receiver, pci};
use nanami_runtime::{RequestError, Word};

pub struct Msi {
    pci: Word,
    address: pci::Address,
    remapping: pci::Remapping,
    command: Option<u32>,
    receiver: Option<Receiver<27, 28>>,
}

impl Msi {
    pub fn new(pci: Word, address: pci::Address, remapping: pci::Remapping) -> Self {
        Self {
            pci,
            address,
            remapping,
            command: None,
            receiver: None,
        }
    }
}

impl Message for Msi {
    fn enable(&mut self) -> Result<bool, RequestError> {
        if !self.remapping.allows_direct_msi() {
            nanami_runtime::println!("[intel-graphics] MSI requires interrupt remapping");
            return Ok(false);
        }
        let Some(route) = pci::inactive_msi(self.pci, self.address)? else {
            return Ok(false);
        };
        // The notification and interrupt slots belong to this queue
        // for its lifetime. Masking PCI MSI does not release either grant.
        if self.command.is_some() {
            return Err(RequestError::Protocol);
        }
        let receiver = match self.receiver.as_ref() {
            Some(receiver) => receiver,
            None => self.receiver.insert(Receiver::new()?),
        };
        self.command = Some(pci::read(self.pci, self.address, 4, 2)?);
        if let Err(error) = route.enable_single(receiver.destination, receiver.vector as u16) {
            self.disable()?;
            return Err(error);
        }
        Ok(true)
    }

    fn wait(&mut self, timer: Word, active: &dyn Fn() -> bool) -> Result<(), RequestError> {
        // Eight 250 ms intervals at most. Even a genuine long-running
        // shader must deliver MI_USER_INTERRUPT before retirement.
        self.receiver
            .as_mut()
            .ok_or(RequestError::Protocol)?
            .wait_message_while(timer, 7, active)
    }

    fn disable(&mut self) -> Result<(), RequestError> {
        pci::disable_message_interrupts(self.pci, self.address)?;
        pci::inactive_msi(self.pci, self.address)?.ok_or(RequestError::Protocol)?;
        let command = self.command.take().ok_or(RequestError::Protocol)?;
        pci::write(self.pci, self.address, 4, 2, command)
    }
}
