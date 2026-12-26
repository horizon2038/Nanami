//! One conventional MSI on the owned pc99 graphics function. No INTx
//! fallback. Notification and interrupt are private to the render queue.
use crate::rcs::Message;
use nanami_client::{device::message::Receiver, pci};
use nanami_runtime::{RequestError, Word};

pub struct Msi {
    pci: Word,
    address: pci::Address,
    command: Option<u32>,
    receiver: Option<Receiver<27, 28>>,
}

impl Msi {
    pub fn new(pci: Word, address: pci::Address) -> Self {
        Self {
            pci,
            address,
            command: None,
            receiver: None,
        }
    }
}

impl Message for Msi {
    fn enable(&mut self) -> Result<(), RequestError> {
        let route = pci::inactive_msi(self.pci, self.address)?.ok_or(RequestError::Unsupported)?;
        let receiver = Receiver::new()?;
        self.command = Some(pci::read(self.pci, self.address, 4, 2)?);
        if let Err(error) = route.enable_single(receiver.destination, receiver.vector as u16) {
            self.disable()?;
            return Err(error);
        }
        self.receiver = Some(receiver);
        Ok(())
    }

    fn wait(&mut self, timer: Word) -> Result<(), RequestError> {
        self.receiver
            .as_mut()
            .ok_or(RequestError::Protocol)?
            .wait_message(timer)
    }

    fn disable(&mut self) -> Result<(), RequestError> {
        pci::disable_message_interrupts(self.pci, self.address)?;
        pci::inactive_msi(self.pci, self.address)?.ok_or(RequestError::Protocol)?;
        let command = self.command.take().ok_or(RequestError::Protocol)?;
        pci::write(self.pci, self.address, 4, 2, command)
    }
}
