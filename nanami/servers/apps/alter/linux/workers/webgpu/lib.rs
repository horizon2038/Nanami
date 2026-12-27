//! Single BGRA render target with an optional storage-buffer compute pass.
//! The caller supplies WGSL. WebGPU validates and compiles the pipelines.
use nanami_uapi::alter::webgpu;
use wgpu::*;
#[cfg(feature = "profile")]
use std::time::{Duration, Instant};

const FORMAT: TextureFormat = TextureFormat::Bgra8Unorm;

pub struct Draw {
    pub clear: Color,
    pub vertices: u32,
    pub instances: u32,
    pub workgroups: Option<[u32; 3]>,
}

pub struct Target {
    device: Device,
    queue: Queue,
    render: RenderPipeline,
    compute: Option<(ComputePipeline, BindGroup)>,
    image: Texture,
    view: TextureView,
    // Separate device-local storage only when the compute pass needs it.
    storage: Option<Buffer>,
    readback: Buffer,
    stride: u32,
    bytes: u64,
    #[cfg(feature = "profile")]
    timing: Timing,
}

/// Cumulative CPU wall time, including descheduling and GPU waits.
#[cfg(feature = "profile")]
#[derive(Default)]
struct Timing {
    frames: u64,
    encode: Duration,
    submit: Duration,
    wait: Duration,
    callback: Duration,
    unmap: Duration,
}

pub fn adapters() -> Vec<Adapter> {
    Instance::new(&InstanceDescriptor {
        backends: Backends::VULKAN,
        flags: InstanceFlags::empty(),
        ..Default::default()
    })
    .enumerate_adapters(Backends::VULKAN)
}

/// Refuse a software ICD even when it is the only device enumerated.
/// Venus exposes the renderer's type, PCI vendor and device to wgpu.
pub fn hardware_venus(info: &AdapterInfo) -> bool {
    info.backend == Backend::Vulkan
        && info.driver == "venus"
        && matches!(info.device_type, DeviceType::IntegratedGpu | DeviceType::DiscreteGpu)
        && info.vendor != 0
        && info.device != 0
}

impl Target {
    #[cfg(feature = "profile")]
    pub fn profile(&self, completions: Duration) -> [u64; webgpu::PROFILE_WORDS] {
        let timing = &self.timing;
        [
            timing.frames,
            timing.encode.as_nanos() as u64,
            timing.submit.as_nanos() as u64,
            timing.wait.as_nanos() as u64,
            timing.callback.as_nanos() as u64,
            timing.unmap.as_nanos() as u64,
            completions.as_nanos() as u64,
        ]
    }

    pub fn new(
        adapter: &Adapter,
        width: u32,
        height: u32,
        source: &str,
        has_compute: bool,
    ) -> Self {
        // With unified memory, write the compute output directly into the
        // mapped result. Keep device-local storage on discrete adapters.
        let direct = has_compute
            && matches!(adapter.get_info().device_type, DeviceType::IntegratedGpu | DeviceType::Cpu)
            && adapter.features().contains(Features::MAPPABLE_PRIMARY_BUFFERS);
        Self::build(adapter, width, height, source, has_compute, direct)
    }

    fn build(
        adapter: &Adapter,
        width: u32,
        height: u32,
        source: &str,
        has_compute: bool,
        direct: bool,
    ) -> Self {
        let (stride, bytes) = webgpu::layout(width, height).expect("WebGPU target size");
        let mut desc = DeviceDescriptor::default();
        if direct {
            desc.required_features |= Features::MAPPABLE_PRIMARY_BUFFERS;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&desc))
            .expect("WebGPU device creation");
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: None,
            source: ShaderSource::Wgsl(source.into()),
        });
        let render = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: VertexState {
                module: &module,
                entry_point: None,
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &module,
                entry_point: None,
                compilation_options: Default::default(),
                targets: &[Some(FORMAT.into())],
            }),
            multiview: None,
            cache: None,
        });
        let compute = has_compute.then(|| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &module,
                entry_point: None,
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let size = Extent3d {
            width,
            height,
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
                size: bytes as u64,
                usage: BufferUsages::COPY_DST | usage,
                mapped_at_creation: false,
            })
        };
        let storage = (has_compute && !direct)
            .then(|| buffer(BufferUsages::COPY_SRC | BufferUsages::STORAGE));
        let readback = buffer(if direct {
            BufferUsages::MAP_READ | BufferUsages::STORAGE
        } else {
            BufferUsages::MAP_READ
        });
        let compute = compute.map(|pipeline| {
            let group = device.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: storage.as_ref().unwrap_or(&readback).as_entire_binding(),
                }],
            });

            (pipeline, group)
        });
        Self {
            device,
            queue,
            render,
            compute,
            image,
            view,
            storage,
            readback,
            stride: stride as u32,
            bytes: bytes as u64,
            #[cfg(feature = "profile")]
            timing: Timing::default(),
        }
    }
    pub fn draw(&mut self, draw: Draw, read: impl FnOnce(&[u8])) {
        #[cfg(feature = "profile")]
        let start = Instant::now();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &self.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(draw.clear),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.render);
            pass.draw(0..draw.vertices, 0..draw.instances);
        }
        let storage = self.storage.as_ref().filter(|_| draw.workgroups.is_some());
        encoder.copy_texture_to_buffer(
            self.image.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: storage.unwrap_or(&self.readback),
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(self.stride),
                    ..Default::default()
                },
            },
            self.image.size(),
        );
        if let Some([x, y, z]) = draw.workgroups {
            let (compute, group) = self.compute.as_ref().expect("compute pipeline required");
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(compute);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(x, y, z);
        }
        if let Some(storage) = storage {
            encoder.copy_buffer_to_buffer(storage, 0, &self.readback, 0, self.bytes);
        }
        let command = encoder.finish();
        #[cfg(feature = "profile")]
        let encoded = Instant::now();
        self.queue.submit([command]);
        #[cfg(feature = "profile")]
        let submitted = Instant::now();
        let slice = self.readback.slice(..);
        slice.map_async(MapMode::Read, |result| result.expect("readback map"));
        self.device.poll(PollType::Wait).expect("wait for WebGPU");

        #[cfg(feature = "profile")]
        let mapped = Instant::now();
        read(&slice.get_mapped_range());
        #[cfg(feature = "profile")]
        let done = Instant::now();
        self.readback.unmap();
        #[cfg(feature = "profile")]
        {
            self.timing.unmap += done.elapsed();
            self.timing.callback += done - mapped;
            self.timing.wait += mapped - submitted;
            self.timing.submit += submitted - encoded;
            self.timing.encode += encoded - start;
            self.timing.frames += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a Vulkan adapter with mappable primary buffers"]
    fn staged_and_direct_draws_match_when_compute_is_toggled() {
        let run = |direct| {
            let adapter = adapters().into_iter().find(|a| {
                a.features().contains(Features::MAPPABLE_PRIMARY_BUFFERS)
            }).unwrap();
            let shader = include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"), "/../../../../../../../tests/graphics/webgpu/src/triangle.wgsl"
            ));
            let mut target = Target::build(&adapter, 64, 64, shader, true, direct);
            assert_eq!(target.storage.is_none(), direct);
            let mut frames = Vec::new();
            for workgroups in [Some([64, 1, 1]), None, Some([64, 1, 1])] {
                target.draw(
                    Draw { clear: Color::RED, vertices: 3, instances: 1, workgroups },
                    |pixels| {
                        let words: Vec<_> = pixels.chunks_exact(4)
                            .map(|p| u32::from_le_bytes(p.try_into().unwrap())).collect();
                        assert_eq!(words[1], 0xff00ff00 ^ u32::from(workgroups.is_some()));
                        assert_eq!(words[4095], 0xffff0000 ^ if workgroups.is_some() { 4095 } else { 0 });
                        frames.push(words);
                    },
                );
            }
            assert_eq!(frames[0], frames[2]);
            frames
        };
        assert_eq!(run(false), run(true));
    }
}
