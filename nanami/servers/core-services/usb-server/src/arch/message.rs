//! One xHCI interrupter on pc99. The controller is halted and reset,
//! USBCMD.INTE and IMAN.IE are clear. The manager has already quiesced
//! firmware messages. Never write an MSI-X table outside the assigned BAR.
use core::ptr;
use nanami_client::{
    device::{PC99_DEVICE_VECTOR_END, PC99_DEVICE_VECTOR_FIRST},
    pci::{self, Address},
};
use nanami_runtime::{RequestError, Word};

const INTX_DISABLE: u32 = 1 << 10;
const MASK_ALL: u32 = 1 << 14;
const ENABLE: u32 = 1 << 15;

pub(super) struct Function {
    pub port: Word,
    pub address: Address,
    pub physical: Word,
}

enum Route {
    Msi(pci::DisabledMsi),
    Msix(Table),
}

struct Table {
    control: Word,
    start: Word,
    count: Word,
}

impl Function {
    fn read(&self, offset: Word, width: Word) -> Result<u32, RequestError> {
        pci::read(self.port, self.address, offset, width)
    }

    fn write_checked(&self, offset: Word, value: u32, mask: u32) -> Result<(), RequestError> {
        pci::write(self.port, self.address, offset, 2, value)?;
        if (self.read(offset, 2)? ^ value) & mask != 0 {
            return Err(RequestError::Protocol);
        }
        Ok(())
    }

    fn verify(&self) -> Result<bool, RequestError> {
        if self.read(8, 4)? >> 8 != 0x0c0330 {
            return Err(RequestError::Protocol);
        }
        let bar = self.read(0x10, 4)?;
        let high = match bar & 7 {
            0 => 0,
            4 => self.read(0x14, 4)? as Word,
            _ => return Err(RequestError::Protocol),
        };
        if (high << 32) | ((bar as Word) & !15) != self.physical {
            return Err(RequestError::Protocol);
        }
        Ok(pci::remapping(self.port, self.address)?.allows_direct_msi())
    }

    fn table(&self, cap: Word, regs_end: Word, bytes: Word) -> Result<Table, RequestError> {
        if cap + 12 > 256 {
            return Err(RequestError::Protocol);
        }
        let count = (self.read(cap + 2, 2)? as Word & 0x7ff) + 1;
        let region = |field, len| {
            let offset = self.read(cap + field, 4)? as Word;
            // BIR occupies the low three bits. Only BAR0 is mapped.
            if offset & 7 != 0 || offset < regs_end || offset + len > bytes {
                return Err(RequestError::Unsupported);
            }
            Ok(offset..offset + len)
        };
        let table = region(4, count * 16)?;
        let pending = region(8, count.div_ceil(64) * 8)?;
        if table.start < pending.end && pending.start < table.end {
            return Err(RequestError::Protocol);
        }
        Ok(Table {
            control: cap + 2,
            start: table.start,
            count,
        })
    }

    fn enable_table(
        &self,
        table: Table,
        base: Word,
        destination: u32,
        vector: u32,
    ) -> Result<(), RequestError> {
        let mode = self.read(table.control, 2)? | ENABLE;
        self.write_checked(table.control, mode | MASK_ALL, ENABLE | MASK_ALL)?;
        // Keep all firmware entries masked. All USB transfer and command
        // completions target interrupter zero. Flush posted writes before
        // unmasking its entry and finally the function.
        let p = (base + table.start) as *mut u32;
        unsafe {
            for i in 0..table.count {
                ptr::write_volatile(p.add(i * 4 + 3), 1);
            }
            ptr::write_volatile(p, destination);
            ptr::write_volatile(p.add(1), 0);
            ptr::write_volatile(p.add(2), vector);
            if ptr::read_volatile(p) != destination
                || ptr::read_volatile(p.add(1)) != 0
                || ptr::read_volatile(p.add(2)) != vector
            {
                return Err(RequestError::Protocol);
            }
            ptr::write_volatile(p.add(3), 0);
            if ptr::read_volatile(p.add(3)) & 1 != 0 {
                return Err(RequestError::Protocol);
            }
        }
        self.write_checked(table.control, mode & !MASK_ALL, ENABLE | MASK_ALL)
    }

    /// A clean refusal leaves the original INTx mode available. A failed
    /// configuration transaction can leave an uncertain source, so keep
    /// controller interrupts off and let polling make progress in that case.
    pub(super) fn enable(
        &self,
        base: Word,
        bytes: Word,
        regs_end: Word,
        receiver: impl FnOnce() -> Result<(Word, Word), RequestError>,
    ) -> Result<Option<&'static str>, RequestError> {
        if !self.verify()? {
            return Ok(None);
        }
        let (msi, msix) = pci::prepare_message_routes(self.port, self.address)?;
        let route = match (msi, msix) {
            (Some(msi), _) => Route::Msi(msi),
            (None, Some(cap)) => match self.table(cap, regs_end, bytes) {
                Ok(table) => Route::Msix(table),
                Err(RequestError::Unsupported) => return Ok(None),
                Err(error) => return Err(error),
            },
            (None, None) => return Ok(None),
        };
        let Ok((target, vector)) = receiver() else {
            return Ok(None);
        };
        if target >= 255 || !(PC99_DEVICE_VECTOR_FIRST..PC99_DEVICE_VECTOR_END).contains(&vector) {
            return Err(RequestError::Protocol);
        }
        let destination = 0xfee0_0000 | (target as u32) << 12;
        let command = self.read(4, 2)?;
        let result = match route {
            Route::Msi(msi) => msi
                .enable_single(destination, vector as u16)
                .map(|()| "MSI"),
            Route::Msix(table) => self
                .write_checked(4, command | INTX_DISABLE, INTX_DISABLE)
                .and_then(|()| self.enable_table(table, base, destination, vector as u32))
                .map(|()| "MSI-X"),
        };
        match result {
            Ok(name) => Ok(Some(name)),
            Err(error) => {
                pci::disable_message_interrupts(self.port, self.address)?;
                self.write_checked(4, command, INTX_DISABLE)?;
                Err(error)
            }
        }
    }
}
