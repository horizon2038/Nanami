//! The Booter temporarily borrows Device Generics before Alpha's allocator exists.
//! Alpha drops BOTH mappings and revokes that borrow before any driver is started.
use super::*;
use crate::nanami_utils::descriptor::{
    make_child_slot_descriptor as child, make_root_slot_descriptor as slot,
};
use nanami_uapi::alpha::AlphaEnvironment;
use nun::capability_call::address_space::Attribute;
use nun::{
    arch, AsCapabilityDescriptor, CapabilityError, CapabilityType, FramebufferInfo, InitInfo,
    InitSlotOffset,
};

const INITIAL_ROOT_RADIX: usize = 8;
const FRAME_NODE_SLOT: usize = 224;
const TABLE_NODE_SLOT: usize = 225;
const SCRATCH_SLOT: usize = 226;
const POOL_SLOT: usize = 227;
const POOL_BITS: usize = 18;
const TABLE_RADIX: usize = 5;
const GENERIC_COUNT: usize = 128;
const TRACE_SLOTS: [usize; 3] = [FRAME_NODE_SLOT, TABLE_NODE_SLOT, POOL_SLOT];

// Booter-only state, accessed on its single startup thread before suspension.
struct Bootstrap {
    root_radix: usize,
    next_table: usize,
    frame_count: usize,
    consumed: [usize; GENERIC_COUNT],
}
static mut BOOTSTRAP: Bootstrap = Bootstrap {
    root_radix: INITIAL_ROOT_RADIX,
    next_table: 0,
    frame_count: 0,
    consumed: [0; GENERIC_COUNT],
};

pub fn consumed(index: usize) -> usize {
    unsafe { BOOTSTRAP.consumed[index] }
}

pub fn start(init: &InitInfo) -> Result<(), CapabilityError> {
    if !enabled() {
        return Ok(());
    }
    let fb = framebuffer(init).ok_or(CapabilityError::InvalidArgument)?;
    let count = pages(fb).ok_or(CapabilityError::InvalidArgument)?;
    if init.generic_list_count > GENERIC_COUNT {
        return Err(CapabilityError::InvalidArgument);
    }
    let state = unsafe { &mut *core::ptr::addr_of_mut!(BOOTSTRAP) };
    let root = InitSlotOffset::ProcessRootNode.as_descriptor();
    for (index, generic) in init.generic_list[..init.generic_list_count]
        .iter()
        .enumerate()
    {
        let bytes = 1usize
            .checked_shl(generic.size_radix as u32)
            .ok_or(CapabilityError::InvalidArgument)?;
        let pool_size = 1 << POOL_BITS;
        let start = generic
            .address
            .checked_add(pool_size - 1)
            .ok_or(CapabilityError::InvalidArgument)?
            & !(pool_size - 1);
        let Some(used) = start
            .checked_add(pool_size)
            .and_then(|end| end.checked_sub(generic.address))
        else {
            continue;
        };
        if generic.is_device || used > bytes {
            continue;
        }
        let source = init
            .get_generic_descriptor_from_index(index)
            .ok_or(CapabilityError::InvalidDescriptor)?;
        arch::generic::convert(
            source,
            CapabilityType::Generic,
            POOL_BITS,
            1,
            root,
            POOL_SLOT,
        )?;
        state.consumed[index] = used;
        break;
    }
    if state.consumed.iter().all(|used| *used == 0) {
        return Err(CapabilityError::InvalidArgument);
    }
    let pool = slot(state.root_radix, POOL_SLOT);
    arch::generic::convert(
        pool,
        CapabilityType::Node,
        FRAME_RADIX,
        1,
        root,
        FRAME_NODE_SLOT,
    )?;
    arch::generic::convert(
        pool,
        CapabilityType::Node,
        TABLE_RADIX,
        1,
        root,
        TABLE_NODE_SLOT,
    )?;
    let frame_node = slot(state.root_radix, FRAME_NODE_SLOT);
    let base = fb.address & !(PAGE_SIZE - 1);
    let mut borrowed = [false; GENERIC_COUNT];
    for page in 0..count {
        let physical = base + page * PAGE_SIZE;
        let index = init.generic_list[..init.generic_list_count]
            .iter()
            .position(|g| {
                g.is_device
                    && physical >= g.address
                    && physical - g.address < (1usize << g.size_radix)
            })
            .ok_or(CapabilityError::InvalidArgument)?;
        let generic = init
            .get_generic_descriptor_from_index(index)
            .ok_or(CapabilityError::InvalidDescriptor)?;
        if !borrowed[index] {
            let mut cursor = init.generic_list[index].address;
            while cursor < physical {
                let bits =
                    (cursor.trailing_zeros() as usize).min((physical - cursor).ilog2() as usize);
                arch::generic::convert(
                    generic,
                    CapabilityType::Generic,
                    bits,
                    1,
                    root,
                    SCRATCH_SLOT,
                )?;
                arch::node::remove(root, SCRATCH_SLOT)?;
                cursor += 1usize << bits;
            }
            borrowed[index] = true;
        }
        arch::generic::convert(
            generic,
            CapabilityType::Frame,
            PAGE_BITS,
            1,
            frame_node,
            page,
        )?;
        state.frame_count += 1;
    }
    state.map_into(InitSlotOffset::ProcessAddressSpace.as_descriptor())?;
    attach(fb);
    Ok(())
}

impl Bootstrap {
    fn map_into(&mut self, address_space: usize) -> Result<(), CapabilityError> {
        let mut page = 0;
        while page < self.frame_count {
            let address = ADDRESS + page * PAGE_SIZE;
            loop {
                let depth =
                    arch::address_space::get_unset_depth(address_space, address, PAGE_BITS)?;
                if depth == 0 {
                    break;
                }
                if depth > 3 || self.next_table >= 1 << TABLE_RADIX {
                    return Err(CapabilityError::InvalidArgument);
                }
                let tables = slot(self.root_radix, TABLE_NODE_SLOT);
                arch::generic::convert(
                    slot(self.root_radix, POOL_SLOT),
                    CapabilityType::PageTable,
                    depth,
                    1,
                    tables,
                    self.next_table,
                )?;
                let table = child(tables, TABLE_RADIX, self.next_table);
                self.next_table += 1;
                arch::address_space::map(address_space, table, address, Attribute::ALL)?;
            }
            let node = slot(self.root_radix, FRAME_NODE_SLOT);
            let attr = Attribute::READ | Attribute::WRITE | Attribute::UNCACHED;
            let count = (self.frame_count - page).min(64 - (address / PAGE_SIZE) % 64);
            if count >= 3 {
                let (status, done) = arch::address_space::map_range(address_space, address, attr, node, page, count);
                status?;
                if done != count { return Err(CapabilityError::Fatal); }
                page += count;
            } else {
                arch::address_space::map(address_space, child(node, FRAME_RADIX, page), address, attr)?;
                page += 1;
            }
        }
        Ok(())
    }
}

pub fn copy_slots(new_root: usize) -> Result<(), CapabilityError> {
    if !enabled() {
        return Ok(());
    }
    for index in TRACE_SLOTS {
        let source = slot(INITIAL_ROOT_RADIX, index);
        match arch::node::copy(new_root, index, source) {
            Err(CapabilityError::PermissionDenied) => arch::node::movec(new_root, index, source)?,
            other => other?,
        }
    }
    Ok(())
}

pub fn set_root_radix(radix: usize) {
    unsafe {
        BOOTSTRAP.root_radix = radix;
    }
}

pub fn map_alpha(address_space: usize) -> Result<(), CapabilityError> {
    if !enabled() {
        return Ok(());
    }
    unsafe { (&mut *core::ptr::addr_of_mut!(BOOTSTRAP)).map_into(address_space) }
}

pub fn release_borrow(environment: &AlphaEnvironment) -> Result<(), CapabilityError> {
    detach();
    let fb = environment.framebuffer;
    let count = pages(fb).ok_or(CapabilityError::InvalidArgument)?;
    let frames = child(
        environment.retired_launcher.capability_space,
        environment.capabilities.root_radix,
        FRAME_NODE_SLOT,
    );
    for page in 0..count {
        let frame = child(frames, FRAME_RADIX, page);
        let address = ADDRESS + page * PAGE_SIZE;
        arch::address_space::unmap(environment.capabilities.address_space, frame, address)?;
        arch::address_space::unmap(environment.retired_launcher.address_space, frame, address)?;
    }
    let base = fb.address & !(PAGE_SIZE - 1);
    let end = base + count * PAGE_SIZE;
    // These are the sole Device conversions so far: no driver is running yet.
    let generics = slot(
        environment.capabilities.root_radix,
        InitSlotOffset::GenericNode as usize,
    );
    for (index, resource) in environment
        .memory_resources()
        .map_err(|_| CapabilityError::InvalidArgument)?
        .iter()
        .enumerate()
    {
        if !resource.is_device()
            || resource.address >= end
            || resource.address + (1usize << resource.size_radix) <= base
        {
            continue;
        }
        loop {
            match arch::node::revoke(generics, index) {
                Err(CapabilityError::TryAgain) => continue,
                result => {
                    result?;
                    break;
                }
            }
        }
    }
    Ok(())
}

pub fn framebuffer(init: &InitInfo) -> Option<FramebufferInformation> {
    let mut raw = [0usize; 13];
    raw.copy_from_slice(&init.arch_info[1..14]);
    let fb = FramebufferInfo::deserialize(&raw);
    let bytes_per_pixel = (fb.bits_per_pixel as usize).checked_div(8)?;
    let row_bytes = (fb.width as usize).checked_mul(bytes_per_pixel)?;
    let stride = fb.stride as usize;
    let stride_bytes = if stride >= row_bytes {
        stride
    } else {
        stride.checked_mul(bytes_per_pixel)?
    };
    let size_bytes = stride_bytes.checked_mul(fb.height as usize)?;
    if fb.address == 0 || fb.width == 0 || fb.height == 0 || bytes_per_pixel == 0 || size_bytes == 0
    {
        return None;
    }
    fb.address.checked_add(size_bytes)?;
    Some(FramebufferInformation {
        display_id: 0,
        address: fb.address,
        size_bytes,
        width: fb.width as usize,
        height: fb.height as usize,
        stride,
        bits_per_pixel: fb.bits_per_pixel as usize,
        red_position: fb.red.position as usize,
        red_size: fb.red.size as usize,
        green_position: fb.green.position as usize,
        green_size: fb.green.size as usize,
        blue_position: fb.blue.position as usize,
        blue_size: fb.blue.size as usize,
    })
}
