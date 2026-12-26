//! Fixed-width, process-local copy of the selected Vulkan renderer's
//! capabilities. Driver features do not grant transport rights.
pub const EXTERNAL_MEMORY: u32 = 1 << 0;
pub const EXTERNAL_SEMAPHORE: u32 = 1 << 1;
pub const TIMELINE_SEMAPHORE: u32 = 1 << 2;
pub const HOST_VISIBLE: u32 = 1 << 3;
pub const IMAGE_MODIFIERS: u32 = 1 << 4;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub vendor_id: u32,
    pub device_id: u32,
    pub device_type: u32,
    pub api_version: u32,
    pub driver_version: u32,
    pub driver_id: u32,
    pub features: u32,
    pub queried: u32,
    pub device_uuid: [u8; 16],
    pub driver_uuid: [u8; 16],
}

const _: () = assert!(core::mem::size_of::<DeviceInfo>() == 64);

impl DeviceInfo {
    /// None means that at least one of the requested bits was not queried.
    pub fn supports(&self, mask: u32) -> Option<bool> {
        (mask != 0 && self.queried & mask == mask).then_some(self.features & mask == mask)
    }
}

impl core::fmt::Display for DeviceInfo {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "type={} vendor={:#x} device={:#x} driver={} revision={:#x} api={:#x} features={:#x} queried={:#x} uuid={:032x} driver-uuid={:032x}",
            self.device_type, self.vendor_id, self.device_id, self.driver_id,
            self.driver_version, self.api_version, self.features, self.queried,
            u128::from_be_bytes(self.device_uuid), u128::from_be_bytes(self.driver_uuid)
        )
    }
}
