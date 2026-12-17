use crate::GpuCompositor;

pub(super) struct Resolve {
    pipeline: wgpu::ComputePipeline,
    buffer: wgpu::Buffer,
}

impl Resolve {
    pub(super) fn run<'a>(slot: &'a mut Option<Self>, gpu: &GpuCompositor) -> Option<(&'a wgpu::Buffer, [u32; 2])> {
        let (_, view, (w, h)) = gpu.accum.as_ref()?;
        let (w, h) = (*w, *h);
        if w == 0 || h == 0 || !w.is_multiple_of(2) || !h.is_multiple_of(2) {
            return None;
        }
        let bytes = u64::from(w.checked_next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)?) * (u64::from(h) * 3 / 2);
        let device = &gpu.device;
        let limits = device.limits();
        if bytes > limits.max_buffer_size || bytes > u64::from(limits.max_storage_buffer_binding_size) {
            return None;
        }
        let make_buffer = || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("NV12 encoder planes"),
                size: bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        };
        let this = slot.get_or_insert_with(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("NV12 resolve"),
                source: wgpu::ShaderSource::Wgsl(format!("{}\n{}", crate::EXPORT_RESOLVE_WGSL, include_str!("nv12.wgsl")).into()),
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("NV12 resolve"),
                layout: None,
                module: &shader,
                entry_point: Some("resolve_nv12"),
                compilation_options: Default::default(),
                cache: None,
            });
            Self { pipeline, buffer: make_buffer() }
        });
        if this.buffer.size() < bytes {
            this.buffer = make_buffer();
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("NV12 resolve"),
            layout: &this.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 1, resource: gpu.srgb_lut_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: this.buffer.as_entire_binding() },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&this.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(32), h.div_ceil(16), 1);
        }
        gpu.queue.submit([encoder.finish()]);
        Some((&this.buffer, [w, h]))
    }
}
