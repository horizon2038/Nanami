//! WebGPU graphics and compute fixture for the Vulkan backend.
use std::time::{Duration, Instant};
use wgpu::*;

const SIDE: u32 = 256;
const BYTES: u64 = SIDE as u64 * SIDE as u64 * 4;
const FRAMES: u32 = 64;
const FORMAT: TextureFormat = TextureFormat::Bgra8Unorm;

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
    let driver = match std::env::args().nth(1).as_deref() {
        Some("lvp") => "llvmpipe",
        Some("venus-lvp") => "venus",
        _ => panic!("usage: webgpu-check lvp|venus-lvp"),
    };
    let instance = Instance::new(&InstanceDescriptor {
        backends: Backends::VULKAN,
        flags: InstanceFlags::empty(),
        ..Default::default()
    });
    let adapter = instance
        .enumerate_adapters(Backends::VULKAN)
        .into_iter()
        .find(|adapter| {
            let info = adapter.get_info();
            println!(
                "wgpu {:?} {} {:?} {}",
                info.backend, info.driver, info.device_type, info.name
            );
            info.backend == Backend::Vulkan
                && info.device_type == DeviceType::Cpu
                && info.driver == driver
                && info.name.contains("llvmpipe")
        })
        .expect("requested Vulkan software driver unavailable");
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor::default()))
        .expect("WebGPU device creation");
    let module = device.create_shader_module(include_wgsl!("triangle.wgsl"));
    let render = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: VertexState {
            module: &module,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module: &module,
            entry_point: Some("fragment"),
            compilation_options: Default::default(),
            targets: &[Some(FORMAT.into())],
        }),
        multiview: None,
        cache: None,
    });
    let compute = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("compute"),
        compilation_options: Default::default(),
        cache: None,
    });
    let size = Extent3d {
        width: SIDE,
        height: SIDE,
        depth_or_array_layers: 1,
    };
    let image = device.create_texture(&TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: FORMAT,
        usage: TextureUsages::COPY_SRC | TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = image.create_view(&Default::default());
    let buffer = |usage| {
        device.create_buffer(&BufferDescriptor {
            label: None,
            size: BYTES,
            usage: BufferUsages::COPY_DST | usage,
            mapped_at_creation: false,
        })
    };
    let storage = buffer(BufferUsages::COPY_SRC | BufferUsages::STORAGE);
    let readback = buffer(BufferUsages::MAP_READ);
    let group = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &compute.get_bind_group_layout(0),
        entries: &[BindGroupEntry {
            binding: 0,
            resource: storage.as_entire_binding(),
        }],
    });
    let mut checked = 0;
    let mut total = Duration::ZERO;
    for frame in 0..FRAMES {
        let (color, clear) = if frame % 2 == 0 {
            (Color::RED, 0xffff0000)
        } else {
            (Color::BLUE, 0xff0000ff)
        };
        let start = Instant::now();
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(color),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&render);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            image.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &storage,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(SIDE * 4),
                    ..Default::default()
                },
            },
            size,
        );
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&compute);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(SIDE * SIDE / 64, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&storage, 0, &readback, 0, BYTES);
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        slice.map_async(MapMode::Read, |result| result.expect("readback map"));
        device.poll(PollType::Wait).expect("wait for WebGPU");
        total += start.elapsed();
        checked += verify(&slice.get_mapped_range(), clear);
        readback.unmap();
    }
    println!(
        "PASS wgpu {driver} frames={FRAMES} checked={checked} ns={}",
        total.as_nanos()
    );
}
