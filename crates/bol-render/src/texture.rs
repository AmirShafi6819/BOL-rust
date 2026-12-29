//! Texture loading, GPU upload, sampling, and the depth buffer (`IMPL-006`).

/// A GPU texture plus the view and sampler needed to bind it for sampling,
/// bundled together so callers don't have to recreate matching views/samplers
/// by hand.
pub struct GpuTexture {
    /// The underlying GPU texture resource.
    pub texture: wgpu::Texture,
    /// A full-texture view, ready to bind.
    pub view: wgpu::TextureView,
    /// A sampler suitable for this texture (nearest-filtered for color
    /// textures by default; see [`create_depth_texture`] for the depth case,
    /// which has no sampler).
    pub sampler: Option<wgpu::Sampler>,
    /// The texture's pixel format.
    pub format: wgpu::TextureFormat,
    /// Width, in texels.
    pub width: u32,
    /// Height, in texels.
    pub height: u32,
}

/// Errors from [`upload_rgba8`].
#[derive(Debug, PartialEq, Eq)]
pub enum TextureUploadError {
    /// `width * height * 4` did not match `rgba.len()`.
    SizeMismatch {
        /// The length actually provided.
        got: usize,
        /// The length required for `width * height` RGBA8 texels.
        expected: usize,
    },
    /// `width` or `height` was zero.
    ZeroSized,
}

impl std::fmt::Display for TextureUploadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SizeMismatch { got, expected } => write!(
                f,
                "RGBA byte buffer length {got} does not match width*height*4 ({expected})"
            ),
            Self::ZeroSized => write!(f, "texture width and height must both be non-zero"),
        }
    }
}

impl std::error::Error for TextureUploadError {}

/// Validates that `rgba.len()` matches `width * height * 4` before any GPU
/// call is made, so a malformed asset fails with a clear error instead of a
/// `wgpu` validation panic deep inside `queue.write_texture`.
fn validate_rgba8_len(width: u32, height: u32, rgba_len: usize) -> Result<(), TextureUploadError> {
    if width == 0 || height == 0 {
        return Err(TextureUploadError::ZeroSized);
    }
    let expected = (width as usize) * (height as usize) * 4;
    if rgba_len != expected {
        return Err(TextureUploadError::SizeMismatch {
            got: rgba_len,
            expected,
        });
    }
    Ok(())
}

/// Uploads a tightly-packed `width x height` RGBA8 (non-sRGB; callers doing
/// color-managed work should pick `Rgba8UnormSrgb` explicitly at the call
/// site if needed) texture to the GPU, with a nearest-filtered sampler (the
/// correct default for a blocky, non-interpolated Bedrock-style texture
/// atlas; callers needing linear filtering can build their own sampler via
/// [`wgpu::Device::create_sampler`] instead).
///
/// # Errors
///
/// Returns [`TextureUploadError`] if `rgba`'s length does not match
/// `width * height * 4`, or if either dimension is zero.
pub fn upload_rgba8(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<GpuTexture, TextureUploadError> {
    validate_rgba8_len(width, height, rgba.len())?;

    let format = wgpu::TextureFormat::Rgba8Unorm;
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        size,
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("bol-render texture sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    });

    Ok(GpuTexture {
        texture,
        view,
        sampler: Some(sampler),
        format,
        width,
        height,
    })
}

/// Uploads a packed terrain atlas image (as produced by
/// [`crate::atlas::pack_atlas_rgba8`]) as a `Rgba8Unorm` texture with a
/// nearest-filtered, clamp-to-edge sampler -- the exact sampling behavior the
/// chunk shader's tile/quadrant decode assumes (nearest never bleeds across
/// the half-texel-inset tile seams; see [`crate::atlas::tile_uv`]).
///
/// Kept as a distinct, documented upload path from [`upload_rgba8`] so future
/// atlas-specific behavior (mip chains, sRGB variants) lands in one place
/// instead of being spread across call sites.
///
/// # Errors
///
/// Returns [`TextureUploadError`] if `rgba`'s length does not match
/// `width * height * 4`, or if either dimension is zero.
pub fn upload_atlas_rgba8(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<GpuTexture, TextureUploadError> {
    upload_rgba8(device, queue, label, width, height, rgba)
}

/// Creates an offscreen color render target usable for scene rendering,
/// readback (`COPY_SRC`), and sampling (for the presentation blit). Used so
/// rendering never depends on the swapchain surface supporting `COPY_SRC`
/// (GL surfaces support render-attachment only).
#[must_use]
pub fn create_color_target(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> GpuTexture {
    let size = wgpu::Extent3d {
        width: width.max(1),
        height: height.max(1),
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("bol-render offscreen scene target"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    GpuTexture {
        texture,
        view,
        sampler: None,
        format,
        width: size.width,
        height: size.height,
    }
}

/// Creates a `Depth32Float` depth-test target sized to the surface. Has no
/// sampler: depth buffers in this renderer are render-attachment-only (no
/// shadow-map sampling yet), so a sampler would be unused dead weight.
#[must_use]
pub fn create_depth_texture(device: &wgpu::Device, width: u32, height: u32) -> GpuTexture {
    let format = wgpu::TextureFormat::Depth32Float;
    let size = wgpu::Extent3d {
        width: width.max(1),
        height: height.max(1),
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("bol-render depth buffer"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    GpuTexture {
        texture,
        view,
        sampler: None,
        format,
        width: size.width,
        height: size.height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rejects_mismatched_buffer_length() {
        assert_eq!(
            validate_rgba8_len(4, 4, 10),
            Err(TextureUploadError::SizeMismatch {
                got: 10,
                expected: 64
            })
        );
    }

    #[test]
    fn validate_rejects_zero_sized_dimensions() {
        assert_eq!(
            validate_rgba8_len(0, 4, 0),
            Err(TextureUploadError::ZeroSized)
        );
        assert_eq!(
            validate_rgba8_len(4, 0, 0),
            Err(TextureUploadError::ZeroSized)
        );
    }

    #[test]
    fn validate_accepts_correctly_sized_buffer() {
        assert_eq!(validate_rgba8_len(2, 2, 16), Ok(()));
    }

    /// Full GPU round trip: requires a real adapter, so it's skipped (not
    /// failed) in headless environments with no GPU at all, per the
    /// project's "never silently claim success" rule -- skip reasons are
    /// printed, not swallowed.
    #[test]
    fn upload_rgba8_round_trip_on_available_adapter() {
        let Some((device, queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        let pixels = [
            255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let tex = upload_rgba8(&device, &queue, "test texture", 2, 2, &pixels)
            .expect("valid 2x2 RGBA8 upload must succeed");
        assert_eq!(tex.width, 2);
        assert_eq!(tex.height, 2);
        assert_eq!(tex.format, wgpu::TextureFormat::Rgba8Unorm);
        assert!(tex.sampler.is_some());
    }

    #[test]
    fn upload_atlas_rgba8_produces_a_bindable_nearest_sampled_texture() {
        let Some((device, queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        // A 2x2-grid (2 tiles per row) atlas of 16px tiles = 32x32 pixels.
        let atlas =
            crate::atlas::build_fallback_atlas(&["minecraft:stone", "minecraft:grass_block"])
                .expect("two fallback tiles must pack");
        let tex = upload_atlas_rgba8(
            &device,
            &queue,
            "test terrain atlas",
            atlas.width,
            atlas.height,
            &atlas.rgba,
        )
        .expect("a valid packed atlas must upload");
        // Two 16px tiles -> full 2x2 square grid.
        assert_eq!((tex.width, tex.height), (32, 32));
        assert_eq!(tex.format, wgpu::TextureFormat::Rgba8Unorm);
        let sampler = tex.sampler.expect("atlas texture must have a sampler");
        // The bind group the chunk pipeline would create must be constructible
        // from the uploaded atlas texture.
        let pipeline =
            crate::pipeline::ChunkPipeline::new(&device, wgpu::TextureFormat::Bgra8UnormSrgb)
                .expect("pipeline must build");
        let _bind_group = pipeline.create_texture_bind_group(&device, &tex.view, &sampler);
    }

    #[test]
    fn upload_atlas_rgba8_propagates_size_and_zero_dimension_errors() {
        let Some((device, queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        assert_eq!(
            upload_atlas_rgba8(&device, &queue, "bad atlas", 4, 4, &[0; 10]),
            Err(TextureUploadError::SizeMismatch {
                got: 10,
                expected: 64
            })
        );
        assert_eq!(
            upload_atlas_rgba8(&device, &queue, "zero atlas", 0, 4, &[]),
            Err(TextureUploadError::ZeroSized)
        );
    }

    #[test]
    fn depth_texture_uses_depth32float_and_has_no_sampler() {
        let Some((device, _queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        let depth = create_depth_texture(&device, 800, 600);
        assert_eq!(depth.format, wgpu::TextureFormat::Depth32Float);
        assert!(depth.sampler.is_none());
        assert_eq!(depth.width, 800);
        assert_eq!(depth.height, 600);
    }

    #[test]
    fn depth_texture_clamps_zero_dimensions_to_one() {
        let Some((device, _queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        let depth = create_depth_texture(&device, 0, 0);
        assert_eq!(depth.width, 1);
        assert_eq!(depth.height, 1);
    }
}
