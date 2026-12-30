//! Serialize a small, position-independent native actor without a second
//! packaged executable. Its code and IPC buffer occupy distinct pages.
use nanami_runtime::{RequestError, Word};

pub(super) struct Image {
    bytes: [u8; 4096],
    length: usize,
}

impl Image {
    pub(super) fn new(code: &[u8], config: usize, parameters: &[u8]) -> Result<Self, RequestError> {
        const CODE: usize = 192;
        let sections = CODE
            .checked_add(code.len())
            .and_then(|size| size.checked_add(7))
            .ok_or(RequestError::InvalidArgument)?
            & !7;
        let strings = sections
            .checked_add(3 * 64)
            .ok_or(RequestError::InvalidArgument)?;
        let symbols = strings
            .checked_add(27)
            .ok_or(RequestError::InvalidArgument)?
            & !7;
        let total = symbols
            .checked_add(48)
            .ok_or(RequestError::InvalidArgument)?;
        if code.is_empty()
            || total > 4096
            || config
                .checked_add(parameters.len())
                .is_none_or(|end| end > code.len())
        {
            return Err(RequestError::InvalidArgument);
        }
        let base: u64 = if cfg!(target_arch = "x86_64") {
            0x0100_0000
        } else {
            0x1000
        };
        let machine: u16 = if cfg!(target_arch = "x86_64") {
            62
        } else {
            183
        };
        let mut image = Self {
            bytes: [0; 4096],
            length: total,
        };
        let bytes = &mut image.bytes;
        bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        bytes[16..18].copy_from_slice(&2u16.to_le_bytes());
        bytes[18..20].copy_from_slice(&machine.to_le_bytes());
        bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
        bytes[24..32].copy_from_slice(&(base + CODE as u64).to_le_bytes());
        bytes[32..40].copy_from_slice(&64u64.to_le_bytes());
        bytes[40..48].copy_from_slice(&(sections as u64).to_le_bytes());
        bytes[52..54].copy_from_slice(&64u16.to_le_bytes());
        bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
        bytes[56..58].copy_from_slice(&2u16.to_le_bytes());
        bytes[58..60].copy_from_slice(&64u16.to_le_bytes());
        bytes[60..62].copy_from_slice(&3u16.to_le_bytes());
        bytes[64..68].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
        bytes[68..72].copy_from_slice(&5u32.to_le_bytes()); // RX
        bytes[80..88].copy_from_slice(&base.to_le_bytes());
        bytes[96..104].copy_from_slice(&((CODE + code.len()) as u64).to_le_bytes());
        bytes[104..112].copy_from_slice(&4096u64.to_le_bytes());
        bytes[112..120].copy_from_slice(&4096u64.to_le_bytes());
        // The IPC buffer is writable, contains no file payload, and must have
        // its absolute symbol even if only hardware message registers are used.
        bytes[120..124].copy_from_slice(&1u32.to_le_bytes());
        bytes[124..128].copy_from_slice(&6u32.to_le_bytes());
        bytes[136..144].copy_from_slice(&(base + 4096).to_le_bytes());
        bytes[160..168].copy_from_slice(&4096u64.to_le_bytes());
        bytes[168..176].copy_from_slice(&4096u64.to_le_bytes());
        let symtab = sections + 64;
        bytes[symtab + 4..symtab + 8].copy_from_slice(&2u32.to_le_bytes());
        bytes[symtab + 24..symtab + 32].copy_from_slice(&(symbols as u64).to_le_bytes());
        bytes[symtab + 32..symtab + 40].copy_from_slice(&48u64.to_le_bytes());
        bytes[symtab + 40..symtab + 44].copy_from_slice(&2u32.to_le_bytes());
        bytes[symtab + 44..symtab + 48].copy_from_slice(&1u32.to_le_bytes());
        bytes[symtab + 48..symtab + 56].copy_from_slice(&8u64.to_le_bytes());
        bytes[symtab + 56..symtab + 64].copy_from_slice(&24u64.to_le_bytes());
        let strtab = sections + 128;
        bytes[strtab + 4..strtab + 8].copy_from_slice(&3u32.to_le_bytes());
        bytes[strtab + 24..strtab + 32].copy_from_slice(&(strings as u64).to_le_bytes());
        bytes[strtab + 32..strtab + 40].copy_from_slice(&20u64.to_le_bytes());
        bytes[strings + 1..strings + 19].copy_from_slice(b"__ipc_buffer_start");
        bytes[symbols + 24..symbols + 28].copy_from_slice(&1u32.to_le_bytes());
        bytes[symbols + 28] = 0x11; // STB_GLOBAL / STT_OBJECT
        bytes[symbols + 30..symbols + 32].copy_from_slice(&0xfff1u16.to_le_bytes());
        bytes[symbols + 32..symbols + 40].copy_from_slice(&(base + 4096).to_le_bytes());
        bytes[symbols + 40..symbols + 48].copy_from_slice(&4096u64.to_le_bytes());
        bytes[CODE..CODE + code.len()].copy_from_slice(code);
        bytes[CODE + config..CODE + config + parameters.len()].copy_from_slice(parameters);
        Ok(image)
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }

    #[cfg(target_os = "none")]
    pub(super) fn spawn(&self, priority: Word) -> Result<Word, RequestError> {
        let image = self.bytes();
        nanami_runtime::request_process_spawn_memory(image.as_ptr() as Word, image.len(), priority)
    }
}
