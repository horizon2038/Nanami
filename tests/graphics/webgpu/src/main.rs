//! WebGPU graphics and compute fixture for the Vulkan backend.
use std::time::{Duration, Instant};
use wgpu::*;

const SIDE: u32 = 256;
const BYTES: u64 = SIDE as u64 * SIDE as u64 * 4;
const FRAMES: u32 = 64;

fn verify(bytes: &[u8], clear: u32) -> usize {
    assert_eq!(bytes.len() as u64, BYTES);
    let mut checked = 0;
    for (index, pixel) in bytes.chunks_exact(4).enumerate() {
        let i = index as u32;
        let diagonal = i % SIDE + i / SIDE;
        let actual = u32::from_le_bytes(pixel.try_into().unwrap()) ^ i;
        if diagonal == SIDE - 1 {
            assert!(actual == clear || actual == 0xff00ff00);
        } else {
            let expected = if diagonal < SIDE - 1 {
                0xff00ff00
            } else {
                clear
            };
            assert_eq!(actual, expected, "pixel {index}");
            checked += 1;
        }
    }
    checked
}

fn main() {
    let (driver, intel) = match std::env::args().nth(1).as_deref() {
        Some("lvp") => ("llvmpipe", false),
        Some("venus-lvp") => ("venus", false),
        Some("venus-intel") => ("venus", true),
        Some("intel") => ("Intel open-source Mesa driver", true),
        _ => panic!("usage: webgpu-check lvp|venus-lvp|venus-intel|intel"),
    };
    let adapter = nanami_wgpu::adapters()
        .into_iter()
        .find(|adapter| {
            let info = adapter.get_info();
            println!(
                "wgpu {:?} {} {:?} {}",
                info.backend, info.driver, info.device_type, info.name
            );
            if intel {
                return info.vendor == 0x8086
                    && info.device_type == DeviceType::IntegratedGpu
                    && info.backend == Backend::Vulkan
                    && if driver == "venus" {
                        nanami_wgpu::hardware_venus(&info)
                    } else {
                        info.driver == driver
                    };
            }
            info.backend == Backend::Vulkan
                && info.device_type == DeviceType::Cpu
                && info.driver == driver
                && info.name.contains("llvmpipe")
        })
        .expect("requested Vulkan adapter unavailable");
    let mut target =
        nanami_wgpu::Target::new(&adapter, SIDE, SIDE, include_str!("triangle.wgsl"), true);
    let mut checked = 0;
    let mut total = Duration::ZERO;
    for frame in 0..FRAMES {
        let (color, clear) = if frame % 2 == 0 {
            (Color::RED, 0xffff0000)
        } else {
            (Color::BLUE, 0xff0000ff)
        };
        let start = Instant::now();
        target.draw(
            nanami_wgpu::Draw {
                clear: color,
                vertices: 3,
                instances: 1,
                workgroups: Some([SIDE * SIDE / 64, 1, 1]),
            },
            |pixels| {
                total += start.elapsed();
                checked += verify(pixels, clear);
            },
        );
    }
    println!(
        "PASS wgpu {driver} frames={FRAMES} checked={checked} ns={}",
        total.as_nanos()
    );
    #[cfg(feature = "profile")]
    {
        let [frames, encode, submit, wait, callback, unmap, _] = target.profile(Duration::ZERO);
        println!(
            "[wgpu.profile] frames={frames} encode-ns={encode} submit-ns={submit} wait-ns={wait} callback-ns={callback} unmap-ns={unmap}"
        );
    }
}
