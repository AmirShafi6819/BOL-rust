//! Offscreen render pipeline (`IMPL-006`): draws a colored triangle to a
//! texture and reads it back, so the pipeline can be correctness-tested
//! without a window or display surface.

const SHADER_SOURCE: &str = r#"
struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) color: vec3<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) in_vertex_index: u32) -> VertexOutput {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 0.5),
        vec2<f32>(-0.5, -0.5),
        vec2<f32>(0.5, -0.5),
    );
    var out: VertexOutput;
    out.clip_position = vec4<f32>(positions[in_vertex_index], 0.0, 1.0);
    out.color = vec3<f32>(1.0, 0.0, 0.0);
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color, 1.0);
}
"#;

/// Errors from the offscreen render path.
#[derive(Debug)]
pub enum RenderError {
    /// No adapter satisfied [`crate::select_best_adapter`].
    NoAdapter,
    /// The adapter could not produce a device/queue.
    Device(wgpu::RequestDeviceError),
    /// Reading the rendered texture back to host memory failed.
    Readback(wgpu::BufferAsyncError),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoAdapter => write!(f, "no suitable graphics adapter found"),
            Self::Device(e) => write!(f, "device request failed: {e}"),
            Self::Readback(e) => write!(f, "texture readback failed: {e}"),
        }
    }
}

impl std::error::Error for RenderError {}

/// Renders a solid-color triangle into a `width` x `height` `Rgba8UnormSrgb`
/// texture using `device`/`queue`, and reads the result back as tightly
/// packed `width * height * 4` RGBA bytes (row-major, top to bottom).
///
/// Used by tests to confirm the shader/pipeline actually executes correctly
/// on a real (possibly software) adapter, without needing a window.
pub fn render_triangle_to_bytes(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let texture_format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("bol-render offscreen target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: texture_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("bol-render triangle shader"),
        source: wgpu::ShaderSource::Wgsl(SHADER_SOURCE.into()),
    });

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("bol-render triangle pipeline layout"),
        bind_group_layouts: &[],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("bol-render triangle pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: texture_format,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("bol-render offscreen encoder"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("bol-render offscreen pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipeline);
        pass.draw(0..3, 0..1);
    }

    let bytes_per_row = width * 4;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("bol-render readback buffer"),
        size: u64::from(bytes_per_row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(encoder.finish()));

    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .expect("device poll failed");
    rx.recv()
        .expect("map_async callback never fired")
        .expect("buffer mapping failed");

    let data = slice
        .get_mapped_range()
        .expect("mapped range unavailable after a successful map_async")
        .to_vec();
    buffer.unmap();
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::request_device;
    use crate::{enumerate_adapters, select_best_adapter};

    #[test]
    fn renders_a_triangle_and_reads_back_real_pixels() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let candidates = enumerate_adapters(&instance);
        let Some((adapter, _)) = candidates
            .iter()
            .min_by_key(|(_, summary)| summary.device_type.rank())
        else {
            eprintln!("no adapter available in this environment; skipping");
            return;
        };
        let best = select_best_adapter(&candidates.iter().map(|(_, s)| *s).collect::<Vec<_>>())
            .expect(
                "select_best_adapter must agree an adapter exists when candidates is non-empty",
            );
        assert_eq!(adapter.get_info().device_type, {
            match best.device_type {
                crate::DeviceType::DiscreteGpu => wgpu::DeviceType::DiscreteGpu,
                crate::DeviceType::IntegratedGpu => wgpu::DeviceType::IntegratedGpu,
                crate::DeviceType::VirtualGpu => wgpu::DeviceType::VirtualGpu,
                crate::DeviceType::Cpu => wgpu::DeviceType::Cpu,
                crate::DeviceType::Other => wgpu::DeviceType::Other,
            }
        });

        let (device, queue) =
            request_device(adapter, "bol-render test device").expect("request_device failed");

        const W: u32 = 64;
        const H: u32 = 64;
        let pixels = render_triangle_to_bytes(&device, &queue, W, H);
        assert_eq!(pixels.len(), (W * H * 4) as usize);

        // Center of the viewport sits inside the triangle (apex at top-center,
        // base near the bottom), so it must be the shader's red, not the clear
        // color. A pixel in a top corner sits outside the triangle and must
        // still show the clear color.
        let pixel_at = |x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * W + x) * 4) as usize;
            [
                pixels[idx],
                pixels[idx + 1],
                pixels[idx + 2],
                pixels[idx + 3],
            ]
        };
        let center = pixel_at(W / 2, H / 2);
        let corner = pixel_at(2, 2);
        assert!(
            center[0] > 200 && center[1] < 50 && center[2] < 50,
            "expected red at the triangle's center, got {center:?}"
        );
        assert!(
            corner[0] < 50 && corner[1] < 50 && corner[2] < 50,
            "expected the clear color outside the triangle, got {corner:?}"
        );
    }
}
