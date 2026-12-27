//! Explicit device provenance, separate from ordinary RAM and COW references.
use super::*;
use alloc::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DevicePage {
    pub frame: CapabilityDescriptor,
    /// Alpha-owned canonical cap, not a descendant of a parent's local copy.
    pub canonical: CapabilityDescriptor,
    pub cache: usize,
    pub maximum: usize,
    pub view: bool,
}

pub(super) struct DevicePages {
    by_va: BTreeMap<usize, DevicePage>,
    by_frame: BTreeMap<CapabilityDescriptor, usize>,
    // Only supervised render windows need descendant tracking. Alpha is
    // the sole writer. Each mapped or quarantined page keeps a reference
    // through unmap and cap removal, including on supervisor death.
    render: BTreeMap<usize, Rc<usize>>,
    low: usize,
    high: usize,
}

impl DevicePages {
    pub(super) const fn new() -> Self {
        Self { by_va: BTreeMap::new(), by_frame: BTreeMap::new(), render: BTreeMap::new(),
            low: usize::MAX, high: 0 }
    }
    pub(super) fn get(&self, va: usize) -> Option<DevicePage> {
        if va < self.low || va >= self.high { return None; }
        self.by_va.get(&va).copied()
    }
    fn insert(&mut self, va: usize, page: DevicePage) -> Result<(), ()> {
        let end = va.checked_add(4096).ok_or(())?;
        if va & 4095 != 0 || va == 0 || page.frame == 0 || page.canonical == 0
            || page.maximum & 1 == 0 || page.maximum & !7 != 0 || page.cache & 7 != 0
            || self.by_va.contains_key(&va) || self.by_frame.contains_key(&page.frame)
        { return Err(()); }
        self.by_va.insert(va, page);
        self.by_frame.insert(page.frame, va);
        self.low = self.low.min(va);
        self.high = self.high.max(end);
        Ok(())
    }
    pub(super) fn remove(&mut self, va: usize) {
        if va < self.low || va >= self.high { return; }
        if let Some(page) = self.by_va.remove(&va) {
            self.by_frame.remove(&page.frame);
            self.render.remove(&va);
            self.low = self.by_va.first_key_value().map_or(usize::MAX, |(&first, _)| first);
            self.high = self.by_va.last_key_value().map_or(0, |(&last, _)| last + 4096);
        }
    }
}

impl VmSpace {
    /// Call before copying/mapping a new device capability. This ledger is not
    /// evidence of cap existence or PTE presence; those still need real ACKs.
    pub fn record_device_page(&mut self, va: usize, page: DevicePage) -> Result<(), ()> {
        if self.find_frame(va).is_some() || self.mapping_is_uncertain(va)
            || self.mapping_deferred(va) || self.private_page_shared(va)
        { return Err(()); }
        self.device_pages.insert(va, page)
    }
    pub fn device_page(&self, va: usize) -> Option<DevicePage> { self.device_pages.get(va) }
    pub fn render_loan(&self, va: usize) -> Option<&Rc<usize>> { self.device_pages.render.get(&va) }
    pub fn record_render_loan(&mut self, va: usize, token: Rc<usize>) -> Result<(), ()> {
        let page = self.device_page(va).ok_or(())?;
        if self.render_loan(va).is_some_and(|t| page.view || Rc::strong_count(t) != 1) {
            return Err(());
        }
        self.device_pages.render.insert(va, token);
        Ok(())
    }
    /// Recovery path for a lost device-loan reply. Include incomplete
    /// copies and uncertain PTEs until their reservations are gone.
    pub fn has_device_capability(&self, canonical: CapabilityDescriptor) -> bool {
        self.device_pages.by_va.values().any(|page| page.canonical == canonical)
    }
    pub fn has_device_pages(&self, start: usize, end: usize) -> bool {
        start < end && start < self.device_pages.high && end > self.device_pages.low
            && self.device_pages.by_va.range(start..end).next().is_some()
    }
    pub fn device_page_snapshot(&self, start: usize, end: usize) -> alloc::vec::Vec<(usize, DevicePage)> {
        if !self.has_device_pages(start, end) { return alloc::vec::Vec::new(); }
        self.device_pages.by_va.range(start..end).map(|(&va, &page)| (va, page)).collect()
    }
    pub fn device_permissions_allowed(&self, start: usize, end: usize, permissions: usize) -> bool {
        !self.has_device_pages(start, end) || self.device_pages.by_va.range(start..end)
            .all(|(_, page)| permissions & !page.maximum == 0)
    }
    pub fn device_mapping_attributes(&self, va: usize, frame: CapabilityDescriptor,
        permissions: usize) -> Option<usize> {
        match self.device_page(va) {
            Some(page) if page.frame != frame || permissions & !page.maximum != 0 => None,
            Some(page) => Some(permissions | page.cache),
            None => Some(permissions),
        }
    }
    /// Privileged copies must preserve the device cache class and maximum
    /// WRITE authority. A readonly view is never an RW Alpha temporary alias.
    pub fn device_copy_attributes(&self, frame: CapabilityDescriptor) -> Option<usize> {
        let va = self.device_pages.by_frame.get(&frame)?;
        let page = self.device_pages.by_va.get(va)?;
        Some(page.cache | (page.maximum & 3))
    }
    /// Only after this exact device MAP and its acknowledgement succeeded.
    pub fn confirm_device_mapping(&mut self, va: usize, permissions: usize) -> Result<(), ()> {
        let page = self.device_page(va).ok_or(())?;
        if self.find_frame(va) != Some(page.frame) || permissions == 0
            || permissions & !page.maximum != 0 { return Err(()); }
        self.uncertain_mappings.remove(&va);
        self.complete_deferred_mapping(va);
        self.set_permissions(va, permissions);
        Ok(())
    }
}
