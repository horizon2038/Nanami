//! Read-only boot DMA status. VT-d rev. 4.1 §§8.3, 11.4. An explicit
//! device or PCI subtree takes precedence over a segment-wide unit.
//! PCI clients cannot supply the register base or change a remapping unit.
use crate::config::Access;
use alloc::vec::Vec;
use core::ptr::read_volatile;
use nanami_client::pci::{Address, Device, Remapping};
use nanami_runtime::{RequestError, Word};

pub struct Units {
    entries: Vec<u8>,
    pages: Vec<(Word, Word)>,
}

impl Units {
    pub fn new(entries: Vec<u8>) -> Self {
        Self {
            entries,
            pages: Vec::new(),
        }
    }

    pub fn status(
        &mut self,
        access: &mut impl Access,
        devices: &[Device],
        target: Address,
    ) -> Result<Remapping, RequestError> {
        if !devices.iter().any(|d| d.address == target) {
            return Err(RequestError::InvalidArgument);
        }
        let Some(base) = resolve(&self.entries, target, |address| {
            let Some(bridge) = devices.iter().find(|d| d.address == address) else {
                // Firmware can describe an unpopulated downstream slot.
                return Ok(None);
            };
            if bridge.class >> 8 != 0x0604 || bridge.header & 0x7f != 1 {
                return Err(RequestError::Protocol);
            }
            let buses = access.read(address, 0x18, 4)?;
            if buses as u8 != address.bus {
                return Err(RequestError::Protocol);
            }
            Ok(Some(((buses >> 8) as u8, (buses >> 16) as u8)))
        })?
        else {
            return Ok(Remapping::NotReported);
        };

        // Re-read status on each request. Only mappings are cached.
        let page = match self.pages.iter().find(|(addr, _)| *addr == base) {
            Some((_, page)) => *page,
            None => {
                self.pages
                    .try_reserve(1)
                    .map_err(|_| RequestError::Unsupported)?;
                let (_, page) = nanami_runtime::request_mmio(base, 4096)?;
                if page == 0 || page & 7 != 0 || page.checked_add(4095).is_none() {
                    return Err(RequestError::Protocol);
                }
                self.pages.push((base, page));
                page
            }
        };
        // SAFETY: page is an aligned mapping retained by this server.
        // Register reads must use their natural widths, not ACPI byte reads.
        let read = |offset: Word| unsafe { read_volatile((page + offset) as *const u32) };
        let version = read(0);
        if version == u32::MAX || version & 0xf0 == 0 {
            return Err(RequestError::Protocol);
        }
        let cap = unsafe { read_volatile((page + 8) as *const u64) };
        let status = read(0x1c);
        if cap == u64::MAX || status == u32::MAX {
            return Err(RequestError::Protocol);
        }
        // PMEN is relevant only when the hardware reports low or high
        // protected memory regions. Reject a transition in either direction.
        let protected_memory = if cap & (3 << 5) != 0 {
            let pmen = read(0x64);
            if pmen == u32::MAX || pmen >> 31 != pmen & 1 {
                return Err(RequestError::Protocol);
            }
            pmen & 1 != 0
        } else {
            false
        };
        Ok(Remapping::Unit {
            translation: status & (1 << 31) != 0,
            protected_memory,
            interrupts: status & (1 << 25) != 0,
        })
    }
}

fn resolve(
    mut entries: &[u8],
    target: Address,
    mut bridge: impl FnMut(Address) -> Result<Option<(u8, u8)>, RequestError>,
) -> Result<Option<Word>, RequestError> {
    if entries.is_empty() {
        return Ok(None); // No DMAR table at all.
    }
    let mut specific = None;
    let mut segment = None;
    let mut found_segment = false;
    while !entries.is_empty() {
        let header = entries.get(..4).ok_or(RequestError::Protocol)?;
        let kind = u16::from_le_bytes([header[0], header[1]]);
        let bytes = u16::from_le_bytes([header[2], header[3]]) as usize;
        if bytes < 4 || bytes > entries.len() {
            return Err(RequestError::Protocol);
        }
        let (entry, rest) = entries.split_at(bytes);
        entries = rest;
        if kind != 0 {
            continue;
        }
        if entry.len() < 16 {
            return Err(RequestError::Protocol);
        }
        if u16::from_le_bytes([entry[6], entry[7]]) != target.segment {
            continue;
        }
        found_segment = true;
        let all = entry[4] & 1 != 0;
        let size = 4096usize << (entry[5] & 15);
        let base = u64::from_le_bytes(entry[8..16].try_into().unwrap()) as Word;
        let mut scopes = &entry[16..];
        let mut matched = false;
        while !scopes.is_empty() {
            let len = *scopes.get(1).ok_or(RequestError::Protocol)? as usize;
            if len < 8 || len % 2 != 0 || len > scopes.len() {
                return Err(RequestError::Protocol);
            }
            let (scope, rest) = scopes.split_at(len);
            scopes = rest;
            match scope[0] {
                1 | 2 if !all => matched |= matches_scope(scope, target, &mut bridge)?,
                3..=5 => {} // IOAPIC, HPET, ACPI namespace
                _ => return Err(RequestError::Protocol),
            }
        }
        if !all && !matched {
            continue;
        }
        let selected = if all { &mut segment } else { &mut specific };
        if selected.replace(base).is_some() || base == 0 || base & (size - 1) != 0 {
            return Err(RequestError::Protocol);
        }
    }
    // A present DMAR must describe at least one unit per PCI segment.
    // An explicit scope can legitimately exclude the selected device.
    if !found_segment {
        return Err(RequestError::Protocol);
    }
    Ok(specific.or(segment))
}

fn matches_scope(
    scope: &[u8],
    target: Address,
    bridge: &mut impl FnMut(Address) -> Result<Option<(u8, u8)>, RequestError>,
) -> Result<bool, RequestError> {
    let mut bus = scope[5];
    let mut path = scope[6..].chunks_exact(2);
    while let Some(pair) = path.next() {
        let (device, function) = (pair[0], pair[1]);
        if device >= 32 || function >= 8 {
            return Err(RequestError::Protocol);
        }
        let address = Address {
            segment: target.segment,
            bus,
            device,
            function,
        };
        let last = path.len() == 0;
        if last && (scope[0] == 1 || address == target) {
            return Ok(address == target);
        }
        let Some((secondary, subordinate)) = bridge(address)? else {
            return Ok(false);
        };
        if secondary == 0 && subordinate == 0 {
            return Ok(false);
        }
        if secondary <= bus || secondary > subordinate {
            return Err(RequestError::Protocol);
        }
        if !(secondary..=subordinate).contains(&target.bus) {
            return Ok(false);
        }
        if last {
            return Ok(true);
        }
        bus = secondary;
    }
    Err(RequestError::Protocol)
}
