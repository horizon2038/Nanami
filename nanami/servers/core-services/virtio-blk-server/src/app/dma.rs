//! Keep every device-visible byte inside the single contiguous DMA allocation.
pub const MAX_TRANSFER_BYTES: usize = nanami_client::block::BLOCK_DEVICE_DEFAULT_SHM_BYTES as usize;

const PAGE: usize = 4096;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VirtqDesc {
    pub addr: u64,
    pub len: u32,
    pub flags: u16,
    pub next: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VirtqUsedElem {
    pub id: u32,
    pub len: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VirtioBlkReqHeader {
    pub request_type: u32,
    pub reserved: u32,
    pub sector: u64,
}

pub struct DmaLayout {
    pub header: usize,
    pub data: usize,
    pub status: usize,
    pub bytes: usize,
}

pub fn used_offset(queue_size: u16) -> usize {
    let count = usize::from(queue_size);
    let available = 4 + count * size_of::<u16>() + 2;
    (count * size_of::<VirtqDesc>() + available).next_multiple_of(PAGE)
}

impl DmaLayout {
    pub fn new(queue_size: u16) -> Option<Self> {
        // Legacy PCI fixes the split ring size. Three descriptors are
        // needed per request. A u16 power of two bounds all calculations.
        if queue_size < 3 || !queue_size.is_power_of_two() {
            return None;
        }
        let used = 4 + usize::from(queue_size) * size_of::<VirtqUsedElem>() + 2;
        let header = (used_offset(queue_size) + used).next_multiple_of(PAGE);
        let data = header + size_of::<VirtioBlkReqHeader>();
        let status = data + MAX_TRANSFER_BYTES;
        Some(Self {
            header,
            data,
            status,
            bytes: (status + 1).next_multiple_of(PAGE),
        })
    }
}
