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
    /// Number of mip levels in the texture (`1` for single-level textures).
    pub mip_level_count: u32,
}

/// Errors from [`upload_rgba8`] and [`upload_rgba8_mipmapped`].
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
    /// A mipmapped upload was given no levels.
    EmptyMipChain,
    /// A mip level's dimensions did not halve the previous level's dimensions.
    MipLevelMismatch {
        /// Zero-based index of the offending level.
        level: u32,
        /// Width that level should have had.
        expected_width: u32,
        /// Height that level should have had.
        expected_height: u32,
        /// Width actually provided.
        width: u32,
        /// Height actually provided.
        height: u32,
    },
    /// The mip chain has more levels than the base dimensions allow.
    TooManyMipLevels {
        /// Number of levels supplied.
        levels: usize,
        /// Maximum number of levels allowed for the base dimensions.
        max: u32,
    },
    /// The texture dimensions overflow the supported byte-size range.
    DimensionsTooLarge,
}

impl std::fmt::Display for TextureUploadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SizeMismatch { got, expected } => write!(
                f,
                "RGBA byte buffer length {got} does not match width*height*4 ({expected})"
            ),
            Self::ZeroSized => write!(f, "texture width and height must both be non-zero"),
            Self::EmptyMipChain => {
                write!(f, "mipmapped texture upload requires at least one level")
            }
            Self::MipLevelMismatch {
                level,
                expected_width,
                expected_height,
                width,
                height,
            } => write!(
                f,
                "mip level {level} has dimensions {width}x{height}, expected {expected_width}x{expected_height}"
            ),
            Self::TooManyMipLevels { levels, max } => {
                write!(
                    f,
                    "mip chain has {levels} levels, but base dimensions allow at most {max}"
                )
            }
            Self::DimensionsTooLarge => f.write_str("texture dimensions are too large"),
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
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|texels| texels.checked_mul(4))
        .ok_or(TextureUploadError::DimensionsTooLarge)?;
    if rgba_len != expected {
        return Err(TextureUploadError::SizeMismatch {
            got: rgba_len,
            expected,
        });
    }
    Ok(())
}

fn rgba8_bytes_per_row(width: u32) -> Result<u32, TextureUploadError> {
    width
        .checked_mul(4)
        .ok_or(TextureUploadError::DimensionsTooLarge)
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
    let bytes_per_row = rgba8_bytes_per_row(width)?;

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
            bytes_per_row: Some(bytes_per_row),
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
        mip_level_count: 1,
    })
}

/// Validates a complete mip chain: non-empty, a correctly-sized base level,
/// level dimensions halving to a minimum of 1 texel, at most the maximum
/// number of levels the base dimensions allow, and per-level buffer lengths
/// matching dimensions.
fn validate_mip_chain(levels: &[(u32, u32, Vec<u8>)]) -> Result<(), TextureUploadError> {
    let Some((base_width, base_height, base_data)) = levels.first() else {
        return Err(TextureUploadError::EmptyMipChain);
    };
    let (base_width, base_height) = (*base_width, *base_height);
    validate_rgba8_len(base_width, base_height, base_data.len())?;
    let max_levels = 32 - base_width.max(base_height).leading_zeros();
    if levels.len() > max_levels as usize {
        return Err(TextureUploadError::TooManyMipLevels {
            levels: levels.len(),
            max: max_levels,
        });
    }
    let mut expected_width = base_width;
    let mut expected_height = base_height;
    for (index, (width, height, data)) in levels.iter().enumerate() {
        if index > 0 {
            expected_width = (expected_width / 2).max(1);
            expected_height = (expected_height / 2).max(1);
        }
        if *width != expected_width || *height != expected_height {
            return Err(TextureUploadError::MipLevelMismatch {
                level: index as u32,
                expected_width,
                expected_height,
                width: *width,
                height: *height,
            });
        }
        validate_rgba8_len(*width, *height, data.len())?;
    }
    Ok(())
}

/// Uploads a complete pre-generated RGBA8 mip chain (`levels[0]` is the base
/// level; each subsequent level must halve the preceding dimensions). Every
/// level is copied into the same GPU texture at its matching `mip_level`, and
/// the returned texture uses a nearest-filtered sampler at every stage
/// (`mag_filter`, `min_filter`, and `mipmap_filter` are all `Nearest`,
/// `ClampToEdge` on all axes) so blocky terrain stays crisp and tile-safe mips
/// never blend across tile edges.
///
/// This is the uploader used by the terrain atlas (`IMPL-021`). The
/// single-level [`upload_rgba8`] is unchanged for non-mipmapped textures.
///
/// # Errors
///
/// Returns [`TextureUploadError`] if `levels` is empty, a base dimension is
/// zero, a level's dimensions do not halve the previous level, the chain is
/// longer than the base dimensions allow, or any level's buffer length does
/// not match its dimensions.
pub fn upload_rgba8_mipmapped(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    levels: &[(u32, u32, Vec<u8>)],
) -> Result<GpuTexture, TextureUploadError> {
    validate_mip_chain(levels)?;
    let (base_width, base_height, _) = &levels[0];
    let (base_width, base_height) = (*base_width, *base_height);
    let mut rows = Vec::with_capacity(levels.len());
    for (width, _, _) in levels {
        rows.push(rgba8_bytes_per_row(*width)?);
    }

    let format = wgpu::TextureFormat::Rgba8Unorm;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: base_width,
            height: base_height,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    for (index, ((width, height, data), bytes_per_row)) in
        levels.iter().zip(rows.iter()).enumerate()
    {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: index as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(*bytes_per_row),
                rows_per_image: Some(*height),
            },
            wgpu::Extent3d {
                width: *width,
                height: *height,
                depth_or_array_layers: 1,
            },
        );
    }
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("bol-render mipmapped texture sampler"),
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
        width: base_width,
        height: base_height,
        mip_level_count: levels.len() as u32,
    })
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
        mip_level_count: 1,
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
        mip_level_count: 1,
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

    #[test]
    fn validate_rejects_dimension_overflow() {
        assert_eq!(
            validate_rgba8_len(u32::MAX, u32::MAX, 0),
            Err(TextureUploadError::DimensionsTooLarge)
        );
        assert_eq!(
            rgba8_bytes_per_row(u32::MAX),
            Err(TextureUploadError::DimensionsTooLarge)
        );
        assert_eq!(rgba8_bytes_per_row(2), Ok(8));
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
        assert_eq!(tex.mip_level_count, 1);
        assert!(tex.sampler.is_some());
    }

    #[test]
    fn mipmapped_upload_validates_chain_shape_and_lengths() {
        let empty: Vec<(u32, u32, Vec<u8>)> = Vec::new();
        assert_eq!(
            validate_mip_chain(&empty),
            Err(TextureUploadError::EmptyMipChain)
        );
        let mismatch = vec![(4, 4, vec![0u8; 4 * 4 * 4]), (1, 2, vec![0u8; 8])];
        assert_eq!(
            validate_mip_chain(&mismatch),
            Err(TextureUploadError::MipLevelMismatch {
                level: 1,
                expected_width: 2,
                expected_height: 2,
                width: 1,
                height: 2,
            })
        );
        let bad_len = vec![(4, 4, vec![0u8; 4 * 4 * 4]), (2, 2, vec![0u8; 3])];
        assert_eq!(
            validate_mip_chain(&bad_len),
            Err(TextureUploadError::SizeMismatch {
                got: 3,
                expected: 16,
            })
        );
        let too_many = vec![
            (2, 2, vec![0u8; 2 * 2 * 4]),
            (1, 1, vec![0u8; 4]),
            (1, 1, vec![0u8; 4]),
        ];
        assert_eq!(
            validate_mip_chain(&too_many),
            Err(TextureUploadError::TooManyMipLevels { levels: 3, max: 2 })
        );
        let valid = vec![
            (4, 4, vec![0u8; 4 * 4 * 4]),
            (2, 2, vec![0u8; 2 * 2 * 4]),
            (1, 1, vec![0u8; 4]),
        ];
        assert_eq!(validate_mip_chain(&valid), Ok(()));
    }

    #[test]
    fn upload_rgba8_mipmapped_round_trip_on_available_adapter() {
        let Some((device, queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        let base = crate::atlas::generate_tile_mip_chain(16, 16, &vec![200u8; 16 * 16 * 4])
            .expect("tile mip chain");
        let tex = upload_rgba8_mipmapped(&device, &queue, "test mipmapped texture", &base)
            .expect("valid mip chain upload must succeed");
        assert_eq!(tex.width, 16);
        assert_eq!(tex.height, 16);
        assert_eq!(tex.mip_level_count, 5);
        assert_eq!(tex.format, wgpu::TextureFormat::Rgba8Unorm);
        assert!(tex.sampler.is_some());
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
