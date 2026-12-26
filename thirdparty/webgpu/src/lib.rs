//! Single BGRA render target with an optional storage-buffer compute pass.
//! The caller supplies WGSL. WebGPU validates and compiles the pipelines.
use nanami_uapi::alter::webgpu;
use wgpu::*;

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
    storage: Buffer,
    readback: Buffer,
    stride: u32,
    bytes: u64,
}

pub fn adapters() -> Vec<Adapter> {
    Instance::new(&InstanceDescriptor {
        backends: Backends::VULKAN,
        flags: InstanceFlags::empty(),
        ..Default::default()
    })
    .enumerate_adapters(Backends::VULKAN)
}

impl Target {
    pub fn new(
        adapter: &Adapter,
        width: u32,
        height: u32,
        source: &str,
        has_compute: bool,
    ) -> Self {
        let (stride, bytes) = webgpu::layout(width, height).expect("WebGPU target size");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&DeviceDescriptor::default()))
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
        let storage = buffer(BufferUsages::COPY_SRC | BufferUsages::STORAGE);
        let readback = buffer(BufferUsages::MAP_READ);
        let compute = compute.map(|pipeline| {
            let group = device.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: storage.as_entire_binding(),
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
        }
    }
    pub fn draw(&mut self, draw: Draw, read: impl FnOnce(&[u8])) {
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
        encoder.copy_texture_to_buffer(
            self.image.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &self.storage,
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
        encoder.copy_buffer_to_buffer(&self.storage, 0, &self.readback, 0, self.bytes);
        self.queue.submit([encoder.finish()]);
        let slice = self.readback.slice(..);
        slice.map_async(MapMode::Read, |result| result.expect("readback map"));
        self.device.poll(PollType::Wait).expect("wait for WebGPU");

        read(&slice.get_mapped_range());
        self.readback.unmap();
    }
}
