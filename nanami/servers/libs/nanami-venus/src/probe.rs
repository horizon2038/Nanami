//! Shared test report ABI, see tests/graphics/native-present.h.
#[repr(C)]
pub struct Report {
    pub version: u32,
    pub api: u32,
    pub vendor: u32,
    pub device: u32,
    pub kind: u32,
    pub name: [u8; 256],
    pub samples: u32,
    pub single_ns: u64,
    pub batched_ns: u64,
    pub family: u32,
    pub verified: u32,
    pub map_ns: u64,
    pub submit_ns: u64,
    pub frames: u32,
    pub checked: u32,
    pub render_ns: u64,
    pub presented: u32,
    pub images: u32,
    pub present_ns: u64,
    pub blends: u32,
    pub pixels: u32,
    pub blend_ns: u64,
    pub info: crate::device::DeviceInfo,
    pub plane_ns: [u64; 2],
    pub plane_pixels: u64,
}

extern "C" {
    pub fn nn_venus_probe(
        connection: *mut core::ffi::c_void,
        resource: u32,
        report: *mut Report,
    ) -> i32;
}

impl Default for Report {
    fn default() -> Self {
        Self {
            version: 0,
            api: 0,
            vendor: 0,
            device: 0,
            kind: 0,
            name: [0; 256],
            samples: 0,
            single_ns: 0,
            batched_ns: 0,
            family: 0,
            verified: 0,
            map_ns: 0,
            submit_ns: 0,
            frames: 0,
            checked: 0,
            render_ns: 0,
            presented: 0,
            images: 0,
            present_ns: 0,
            blends: 0,
            pixels: 0,
            blend_ns: 0,
            info: Default::default(),
            plane_ns: [0; 2],
            plane_pixels: 0,
        }
    }
}
