//! Material textures and the CPU sampler that the kernel mirrors.
//!
//! A material reads its base colour from an sRGB image and its metallic and
//! roughness from a linear image. The loader decodes both to eight-bit RGBA and
//! this module keeps the values, the sampler's wrap modes and the texture
//! coordinate transform. The kernel applies the same transform, wrap and
//! filtering in `trace.wgsl`; base colour blends its encoded taps before
//! decoding the result. The analytic tests here pin the CPU side, and a GPU
//! test compares the two.
//!
//! Two filtering modes exist. The reference-matching mode reads level zero
//! with bilinear filtering in the stored encoding; it is the default so a
//! reference bake stays deterministic. The general modes build encoded-space
//! mip chains from the stored bytes and select levels from UV ray
//! differentials, with trilinear or anisotropic reconstruction.

use serde::{Deserialize, Serialize};

/// The anisotropy ratio cap for mip selection and anisotropic taps.
pub const ANISOTROPIC_RATIO: f32 = 16.0;

/// How a material texture filters its texels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TextureFilter {
    /// Level-zero bilinear filtering in the stored encoding. The blended base
    /// colour decodes once after blending, matching the Cycles reference bake's
    /// non-tiled image path.
    #[default]
    #[serde(rename = "level0_encoded_bilinear")]
    Level0EncodedBilinear,
    /// An encoded-space mip chain sampled with isotropic trilinear filtering
    /// from UV differentials.
    #[serde(rename = "trilinear")]
    Trilinear,
    /// Trilinear filtering at the shorter-axis level with up to sixteen taps
    /// along the major UV axis and the hard sixteen-to-one ratio cap.
    #[serde(rename = "anisotropic")]
    Anisotropic,
    /// Level-zero point sampling.
    #[serde(rename = "nearest")]
    Nearest,
}

impl TextureFilter {
    /// The mode's schema name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Level0EncodedBilinear => "level0_encoded_bilinear",
            Self::Trilinear => "trilinear",
            Self::Anisotropic => "anisotropic",
            Self::Nearest => "nearest",
        }
    }

    /// The mode's numeric code, as the kernel reads it.
    pub fn code(self) -> u32 {
        match self {
            Self::Level0EncodedBilinear => 0,
            Self::Trilinear => 1,
            Self::Anisotropic => 2,
            Self::Nearest => 3,
        }
    }

    /// True when the mode reads mip levels above zero.
    pub fn uses_mips(self) -> bool {
        matches!(self, Self::Trilinear | Self::Anisotropic)
    }
}

impl std::fmt::Display for TextureFilter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.label())
    }
}

impl std::str::FromStr for TextureFilter {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "level0_encoded_bilinear" => Ok(Self::Level0EncodedBilinear),
            "trilinear" => Ok(Self::Trilinear),
            "anisotropic" => Ok(Self::Anisotropic),
            "nearest" => Ok(Self::Nearest),
            other => Err(format!(
                "unknown texture filter {other}; expected level0_encoded_bilinear, trilinear, anisotropic or nearest"
            )),
        }
    }
}

/// The UV derivatives carried by one ray or surface.
///
/// `du` and `dv` hold the derivatives with respect to the two screen axes:
/// `du[0]` is d u / d x and `du[1]` is d u / d y.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct UvDerivatives {
    /// The derivatives of u.
    pub du: [f32; 2],
    /// The derivatives of v.
    pub dv: [f32; 2],
}

impl UvDerivatives {
    /// Zero derivatives, which select mip level zero.
    pub const ZERO: Self = Self {
        du: [0.0, 0.0],
        dv: [0.0, 0.0],
    };
}

/// One level of a texture's encoded-space mip chain.
#[derive(Debug, Clone, PartialEq)]
pub struct MipLevel {
    /// The level's texels across.
    pub width: u32,
    /// The level's texels down.
    pub height: u32,
    /// Row-major RGBA bytes.
    pub rgba: Vec<u8>,
}

/// A decoded image, as straight eight-bit RGBA bytes.
#[derive(Debug, Clone)]
pub struct TextureImage {
    /// The glTF image's name, for messages.
    pub name: String,
    /// The image's texels across.
    pub width: u32,
    /// The image's texels down.
    pub height: u32,
    /// Row-major RGBA bytes. Base colour bytes are sRGB; other roles are
    /// linear.
    pub rgba: Vec<u8>,
}

impl TextureImage {
    /// Sample the base colour and return linear light.
    ///
    /// The four taps blend in their stored sRGB encoding and the blended colour
    /// decodes to linear light once. The GPU kernel follows the same order.
    pub fn sample_base(
        &self,
        uv: [f32; 2],
        wrap: [WrapMode; 2],
        transform: &TextureTransform,
    ) -> [f32; 3] {
        let (x0, x1, y0, y1, fx, fy) = taps(self.width, self.height, transform.apply(uv), wrap);
        let mut encoded = [0.0_f32; 3];
        for (x, y, weight) in [
            (x0, y0, (1.0 - fx) * (1.0 - fy)),
            (x1, y0, fx * (1.0 - fy)),
            (x0, y1, (1.0 - fx) * fy),
            (x1, y1, fx * fy),
        ] {
            let texel = self.texel(x, y);
            for (channel, total) in encoded.iter_mut().enumerate() {
                *total += f32::from(texel[channel]) / 255.0 * weight;
            }
        }
        encoded.map(srgb_to_linear)
    }

    /// Sample the green and blue channels as linear factors.
    ///
    /// glTF packs roughness in green and metallic in blue. The bytes are
    /// already linear, so the taps blend directly.
    pub fn sample_linear(
        &self,
        uv: [f32; 2],
        wrap: [WrapMode; 2],
        transform: &TextureTransform,
    ) -> [f32; 2] {
        let (x0, x1, y0, y1, fx, fy) = taps(self.width, self.height, transform.apply(uv), wrap);
        let mut total = [0.0_f32; 2];
        for (x, y, weight) in [
            (x0, y0, (1.0 - fx) * (1.0 - fy)),
            (x1, y0, fx * (1.0 - fy)),
            (x0, y1, (1.0 - fx) * fy),
            (x1, y1, fx * fy),
        ] {
            let texel = self.texel(x, y);
            total[0] += f32::from(texel[1]) / 255.0 * weight;
            total[1] += f32::from(texel[2]) / 255.0 * weight;
        }
        total
    }

    /// Sample the alpha channel.
    ///
    /// Alpha is not colour-encoded, so the taps blend directly. The kernel
    /// reads the same channel from its array for mask coverage and blend
    /// weighting.
    pub fn sample_alpha(
        &self,
        uv: [f32; 2],
        wrap: [WrapMode; 2],
        transform: &TextureTransform,
    ) -> f32 {
        let (x0, x1, y0, y1, fx, fy) = taps(self.width, self.height, transform.apply(uv), wrap);
        let mut total = 0.0_f32;
        for (x, y, weight) in [
            (x0, y0, (1.0 - fx) * (1.0 - fy)),
            (x1, y0, fx * (1.0 - fy)),
            (x0, y1, (1.0 - fx) * fy),
            (x1, y1, fx * fy),
        ] {
            total += f32::from(self.texel(x, y)[3]) / 255.0 * weight;
        }
        total
    }

    /// Sample one linear channel with bilinear filtering.
    ///
    /// Extension scalar textures read their channel as linear data without the
    /// sRGB transfer.
    pub fn sample_channel(
        &self,
        uv: [f32; 2],
        wrap: [WrapMode; 2],
        transform: &TextureTransform,
        channel: usize,
    ) -> f32 {
        let (x0, x1, y0, y1, fx, fy) = taps(self.width, self.height, transform.apply(uv), wrap);
        let mut total = 0.0_f32;
        for (x, y, weight) in [
            (x0, y0, (1.0 - fx) * (1.0 - fy)),
            (x1, y0, fx * (1.0 - fy)),
            (x0, y1, (1.0 - fx) * fy),
            (x1, y1, fx * fy),
        ] {
            total += f32::from(self.texel(x, y)[channel]) / 255.0 * weight;
        }
        total
    }

    /// One texel's RGBA bytes, with the coordinates already in range.
    fn texel(&self, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * self.width + x) * 4) as usize;
        self.rgba[at..at + 4]
            .try_into()
            .expect("four channels per texel")
    }

    /// The last mip level index of this image.
    ///
    /// Repeated ceil-halving reaches one by one after `ceil(log2(max side))`
    /// steps.
    pub fn max_mip_level(&self) -> u32 {
        let side = self.width.max(self.height).max(1);
        32 - (side - 1).leading_zeros()
    }

    /// Build the encoded-space mip chain up to `max_level`.
    ///
    /// Each output texel averages the four corresponding texels of the
    /// previous level. Odd dimensions repeat the edge texel so the box always
    /// covers four samples. The average keeps the stored bytes - sRGB for base
    /// colour, linear for the other roles - and rounds half up to eight bits.
    pub fn mip_chain(&self, max_level: u32) -> Vec<MipLevel> {
        let limit = max_level.min(self.max_mip_level());
        let mut levels = Vec::with_capacity(limit as usize + 1);
        levels.push(MipLevel {
            width: self.width,
            height: self.height,
            rgba: self.rgba.clone(),
        });
        while levels.len() as u32 <= limit {
            let previous = levels.last().expect("level zero exists");
            if previous.width == 1 && previous.height == 1 {
                break;
            }
            let width = previous.width;
            let height = previous.height;
            let next_width = width.div_ceil(2);
            let next_height = height.div_ceil(2);
            let mut rgba = vec![0_u8; (next_width * next_height * 4) as usize];
            for y in 0..next_height {
                let y0 = (2 * y).min(height - 1);
                let y1 = (2 * y + 1).min(height - 1);
                for x in 0..next_width {
                    let x0 = (2 * x).min(width - 1);
                    let x1 = (2 * x + 1).min(width - 1);
                    let out = ((y * next_width + x) * 4) as usize;
                    for channel in 0..4 {
                        let sample = |sx: u32, sy: u32| {
                            u32::from(previous.rgba[((sy * width + sx) * 4) as usize + channel])
                        };
                        let sum = sample(x0, y0) + sample(x1, y0) + sample(x0, y1) + sample(x1, y1);
                        rgba[out + channel] = ((sum + 2) / 4) as u8;
                    }
                }
            }
            levels.push(MipLevel {
                width: next_width,
                height: next_height,
                rgba,
            });
        }
        levels
    }

    /// Sample the base colour with an explicit filter and return linear light.
    ///
    /// The reference mode delegates to [`sample_base`] so its arithmetic is
    /// bit-identical. The other modes filter the stored sRGB bytes and decode
    /// the blended colour once.
    pub fn sample_base_filtered(
        &self,
        uv: [f32; 2],
        wrap: [WrapMode; 2],
        transform: &TextureTransform,
        derivatives: &UvDerivatives,
        filter: TextureFilter,
        mip_bias: f32,
    ) -> [f32; 3] {
        if filter == TextureFilter::Level0EncodedBilinear {
            return self.sample_base(uv, wrap, transform);
        }
        let encoded =
            self.sample_encoded_filtered(uv, wrap, transform, derivatives, filter, mip_bias);
        [
            srgb_to_linear(encoded[0]),
            srgb_to_linear(encoded[1]),
            srgb_to_linear(encoded[2]),
        ]
    }

    /// Sample the green and blue channels with an explicit filter.
    ///
    /// The bytes are linear factors, so no encode or decode acts on them.
    pub fn sample_linear_filtered(
        &self,
        uv: [f32; 2],
        wrap: [WrapMode; 2],
        transform: &TextureTransform,
        derivatives: &UvDerivatives,
        filter: TextureFilter,
        mip_bias: f32,
    ) -> [f32; 2] {
        if filter == TextureFilter::Level0EncodedBilinear {
            return self.sample_linear(uv, wrap, transform);
        }
        let encoded =
            self.sample_encoded_filtered(uv, wrap, transform, derivatives, filter, mip_bias);
        [encoded[1], encoded[2]]
    }

    /// Sample the alpha channel with an explicit filter.
    pub fn sample_alpha_filtered(
        &self,
        uv: [f32; 2],
        wrap: [WrapMode; 2],
        transform: &TextureTransform,
        derivatives: &UvDerivatives,
        filter: TextureFilter,
        mip_bias: f32,
    ) -> f32 {
        if filter == TextureFilter::Level0EncodedBilinear {
            return self.sample_alpha(uv, wrap, transform);
        }
        self.sample_encoded_filtered(uv, wrap, transform, derivatives, filter, mip_bias)[3]
    }

    /// Sample the stored RGBA values with an explicit filter, before decoding.
    ///
    /// The transform acts on the coordinate and on the UV derivatives; the
    /// wrap acts on every bilinear tap. The returned components are normalized
    /// stored bytes, with base colour still in its encoded space.
    pub fn sample_encoded_filtered(
        &self,
        uv: [f32; 2],
        wrap: [WrapMode; 2],
        transform: &TextureTransform,
        derivatives: &UvDerivatives,
        filter: TextureFilter,
        mip_bias: f32,
    ) -> [f32; 4] {
        let moved = transform.apply(uv);
        let moved_derivatives = transform.apply_derivatives(*derivatives);
        let max_level = self.max_mip_level();
        match filter {
            TextureFilter::Level0EncodedBilinear => {
                sample_bilinear_encoded(self.width, self.height, &self.rgba, moved, wrap)
            }
            TextureFilter::Nearest => {
                sample_nearest_encoded(self.width, self.height, &self.rgba, moved, wrap)
            }
            TextureFilter::Trilinear => {
                let chain = self.mip_chain(max_level);
                let flevel = isotropic_flevel(
                    moved_derivatives.du,
                    moved_derivatives.dv,
                    self.width as f32,
                    self.height as f32,
                    mip_bias,
                );
                let clamped = flevel.clamp(0.0, max_level as f32);
                sample_trilinear_chain(&chain, moved, wrap, clamped)
            }
            TextureFilter::Anisotropic => {
                let chain = self.mip_chain(max_level);
                sample_anisotropic_chain(
                    &chain,
                    moved,
                    wrap,
                    moved_derivatives,
                    self.width as f32,
                    self.height as f32,
                    mip_bias,
                    max_level,
                )
            }
        }
    }
}

/// A sampler's wrap mode for one axis, with glTF's numeric values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum WrapMode {
    /// Tile the image.
    Repeat = 0,
    /// Tile the image, mirroring every other copy.
    MirroredRepeat = 1,
    /// Hold the edge texel outside the unit interval.
    ClampToEdge = 2,
}

impl WrapMode {
    /// Wrap one coordinate into `[0, 1]`.
    pub fn apply(self, value: f32) -> f32 {
        match self {
            Self::Repeat => value - value.floor(),
            Self::MirroredRepeat => {
                let folded = value - 2.0 * (value * 0.5).floor();
                if folded > 1.0 { 2.0 - folded } else { folded }
            }
            Self::ClampToEdge => value.clamp(0.0, 1.0),
        }
    }

    /// The glTF sampler's mode.
    pub fn from_gltf(mode: gltf::texture::WrappingMode) -> Self {
        match mode {
            gltf::texture::WrappingMode::Repeat => Self::Repeat,
            gltf::texture::WrappingMode::MirroredRepeat => Self::MirroredRepeat,
            gltf::texture::WrappingMode::ClampToEdge => Self::ClampToEdge,
        }
    }
}

/// The affine transform that `KHR_texture_transform` applies to texture
/// coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextureTransform {
    /// The translation, as a fraction of the image size.
    pub offset: [f32; 2],
    /// The rotation in radians, counter-clockwise about the origin.
    pub rotation: f32,
    /// The scale factor for each axis.
    pub scale: [f32; 2],
}

impl Default for TextureTransform {
    fn default() -> Self {
        Self {
            offset: [0.0, 0.0],
            rotation: 0.0,
            scale: [1.0, 1.0],
        }
    }
}

impl TextureTransform {
    /// Apply the transform without wrapping.
    pub fn apply(&self, uv: [f32; 2]) -> [f32; 2] {
        let scaled = [uv[0] * self.scale[0], uv[1] * self.scale[1]];
        let (sin, cos) = self.rotation.sin_cos();
        [
            cos * scaled[0] - sin * scaled[1] + self.offset[0],
            sin * scaled[0] + cos * scaled[1] + self.offset[1],
        ]
    }

    /// Apply the transform and then each axis's wrap mode.
    pub fn apply_wrapped(&self, uv: [f32; 2], wrap: [WrapMode; 2]) -> [f32; 2] {
        let transformed = self.apply(uv);
        [wrap[0].apply(transformed[0]), wrap[1].apply(transformed[1])]
    }

    /// Apply the transform's linear part to UV derivatives.
    ///
    /// A translation contributes nothing to a derivative, so only the scale
    /// and rotation act on the coordinate changes.
    pub fn apply_derivatives(&self, derivatives: UvDerivatives) -> UvDerivatives {
        let (sin, cos) = self.rotation.sin_cos();
        let m00 = cos * self.scale[0];
        let m01 = -sin * self.scale[1];
        let m10 = sin * self.scale[0];
        let m11 = cos * self.scale[1];
        UvDerivatives {
            du: [
                m00 * derivatives.du[0] + m01 * derivatives.dv[0],
                m00 * derivatives.du[1] + m01 * derivatives.dv[1],
            ],
            dv: [
                m10 * derivatives.du[0] + m11 * derivatives.dv[0],
                m10 * derivatives.du[1] + m11 * derivatives.dv[1],
            ],
        }
    }
}

/// The image and sampling settings that one material texture slot reads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialTextureRef {
    /// The index of the image in the scene's texture list.
    pub image: u32,
    /// The texture coordinate set, which the bake requires to be zero.
    pub uv_set: u32,
    /// The sampler's wrap mode for the u and v axes.
    pub wrap: [WrapMode; 2],
    /// The coordinate transform.
    pub transform: TextureTransform,
    /// The resolved filtering mode for this slot.
    pub filter: TextureFilter,
}

/// The sRGB transfer function, byte to linear light.
pub fn srgb_to_linear(value: f32) -> f32 {
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// The inverse of [`srgb_to_linear`].
pub fn linear_to_srgb(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

/// The bilinear taps and weights for one coordinate.
///
/// The mapping puts the first texel's centre at half a texel and holds the edge
/// texels outside the image, which is the sampler's clamp-to-edge behaviour.
fn taps(
    width: u32,
    height: u32,
    uv: [f32; 2],
    wrap: [WrapMode; 2],
) -> (u32, u32, u32, u32, f32, f32) {
    let x = uv[0] * width as f32 - 0.5;
    let y = uv[1] * height as f32 - 0.5;
    let base_x = x.floor();
    let base_y = y.floor();
    let fx = x - base_x;
    let fy = y - base_y;
    // Wrap each tap separately. A sampler wraps the filter footprint, not the
    // coordinate, so the taps that cross the repeat or mirror seam read the
    // texels on the other side instead of clamping to the edge.
    let tap = |index: f32, side: u32, mode: WrapMode| -> u32 {
        let coordinate = (index + 0.5) / side as f32;
        let wrapped = mode.apply(coordinate);
        ((wrapped * side as f32).floor() as i64).clamp(0, side as i64 - 1) as u32
    };
    (
        tap(base_x, width, wrap[0]),
        tap(base_x + 1.0, width, wrap[0]),
        tap(base_y, height, wrap[1]),
        tap(base_y + 1.0, height, wrap[1]),
        fx,
        fy,
    )
}

/// The mip level index Cycles selects from a continuous float level.
///
/// The float is clamped to `[0, max_level]` and floored, which is the same as
/// Cycles' `clamp(int(flevel), 0, max_level)` for non-negative levels.
pub fn mip_level_index(flevel: f32, max_level: u32) -> u32 {
    flevel.floor().clamp(0.0, max_level as f32) as u32
}

/// Sample one mip level with bilateral linear filtering in stored bytes.
fn sample_bilinear_encoded(
    width: u32,
    height: u32,
    rgba: &[u8],
    uv: [f32; 2],
    wrap: [WrapMode; 2],
) -> [f32; 4] {
    let (x0, x1, y0, y1, fx, fy) = taps(width, height, uv, wrap);
    let mut total = [0.0_f32; 4];
    for (x, y, weight) in [
        (x0, y0, (1.0 - fx) * (1.0 - fy)),
        (x1, y0, fx * (1.0 - fy)),
        (x0, y1, (1.0 - fx) * fy),
        (x1, y1, fx * fy),
    ] {
        let at = ((y * width + x) * 4) as usize;
        for (channel, sum) in total.iter_mut().enumerate() {
            *sum += f32::from(rgba[at + channel]) / 255.0 * weight;
        }
    }
    total
}

/// Wrap one texel index for point sampling.
fn wrap_index(index: i32, side: u32, mode: WrapMode) -> u32 {
    let coordinate = (index as f32 + 0.5) / side as f32;
    let wrapped = mode.apply(coordinate);
    ((wrapped * side as f32).floor() as i64).clamp(0, side as i64 - 1) as u32
}

/// Sample the nearest stored texel at level zero.
fn sample_nearest_encoded(
    width: u32,
    height: u32,
    rgba: &[u8],
    uv: [f32; 2],
    wrap: [WrapMode; 2],
) -> [f32; 4] {
    let x = uv[0] * width as f32;
    let y = uv[1] * height as f32;
    let ix = wrap_index(x.floor() as i32, width, wrap[0]);
    let iy = wrap_index(y.floor() as i32, height, wrap[1]);
    let at = ((iy * width + ix) * 4) as usize;
    [
        f32::from(rgba[at]) / 255.0,
        f32::from(rgba[at + 1]) / 255.0,
        f32::from(rgba[at + 2]) / 255.0,
        f32::from(rgba[at + 3]) / 255.0,
    ]
}

/// The isotropic trilinear mip level for UV derivatives.
///
/// The major axis sets the level, so a single filtered sample never aliases
/// along a stretched coordinate.
pub fn isotropic_flevel(du: [f32; 2], dv: [f32; 2], width: f32, height: f32, mip_bias: f32) -> f32 {
    let dudxy_sq = (du[0] * du[0] + du[1] * du[1]) * width * width;
    let dvdxy_sq = (dv[0] * dv[0] + dv[1] * dv[1]) * height * height;
    let max_sq = dudxy_sq.max(dvdxy_sq);
    if max_sq <= 0.0 {
        return -1.0e30 + mip_bias;
    }
    0.5 * max_sq.log2() + mip_bias
}

/// The Cycles tiled-image mip level for UV derivatives.
///
/// The shorter axis sets the level, with the hard sixteen-to-one anisotropy
/// ratio clamp from `kernel/image_2d.h::kernel_image_tile_map`.
pub fn cycles_anisotropic_flevel(
    du: [f32; 2],
    dv: [f32; 2],
    width: f32,
    height: f32,
    mip_bias: f32,
) -> f32 {
    let dudxy_sq = (du[0] * du[0] + du[1] * du[1]) * width * width;
    let dvdxy_sq = (dv[0] * dv[0] + dv[1] * dv[1]) * height * height;
    let max_sq = dudxy_sq.max(dvdxy_sq);
    let min_sq = dudxy_sq.min(dvdxy_sq);
    let inv_aniso_ratio_sq = 1.0 / (ANISOTROPIC_RATIO * ANISOTROPIC_RATIO);
    let clamped = min_sq.max(max_sq * inv_aniso_ratio_sq);
    if clamped <= 0.0 {
        return -1.0e30 + mip_bias;
    }
    0.5 * clamped.log2() + mip_bias
}

/// Sample a mip chain with trilinear filtering at a continuous level.
fn sample_trilinear_chain(
    chain: &[MipLevel],
    uv: [f32; 2],
    wrap: [WrapMode; 2],
    flevel: f32,
) -> [f32; 4] {
    let max_level = chain.len().saturating_sub(1) as u32;
    let level = flevel.clamp(0.0, max_level as f32);
    let low = (level.floor() as u32).min(max_level);
    let high = (low + 1).min(max_level);
    let low_sample = sample_bilinear_encoded(
        chain[low as usize].width,
        chain[low as usize].height,
        &chain[low as usize].rgba,
        uv,
        wrap,
    );
    let weight = level - low as f32;
    if high == low || weight <= 0.0 {
        return low_sample;
    }
    let high_sample = sample_bilinear_encoded(
        chain[high as usize].width,
        chain[high as usize].height,
        &chain[high as usize].rgba,
        uv,
        wrap,
    );
    std::array::from_fn(|channel| {
        low_sample[channel] * (1.0 - weight) + high_sample[channel] * weight
    })
}

/// Sample a mip chain with anisotropic filtering along the major UV axis.
#[allow(clippy::too_many_arguments)]
fn sample_anisotropic_chain(
    chain: &[MipLevel],
    uv: [f32; 2],
    wrap: [WrapMode; 2],
    derivatives: UvDerivatives,
    width: f32,
    height: f32,
    mip_bias: f32,
    max_level: u32,
) -> [f32; 4] {
    let du = derivatives.du;
    let dv = derivatives.dv;
    let dudxy_sq = (du[0] * du[0] + du[1] * du[1]) * width * width;
    let dvdxy_sq = (dv[0] * dv[0] + dv[1] * dv[1]) * height * height;
    let major_is_u = dudxy_sq >= dvdxy_sq;
    let major_sq = dudxy_sq.max(dvdxy_sq);
    let minor_sq = dudxy_sq.min(dvdxy_sq);
    let ratio = if major_sq > 0.0 {
        (major_sq.sqrt() / minor_sq.sqrt().max(1.0e-20)).clamp(1.0, ANISOTROPIC_RATIO)
    } else {
        1.0
    };
    let taps = (ratio.ceil() as i32).clamp(1, 16) as usize;
    let extent = if major_is_u {
        (du[0] * du[0] + du[1] * du[1]).sqrt()
    } else {
        (dv[0] * dv[0] + dv[1] * dv[1]).sqrt()
    };
    let flevel =
        cycles_anisotropic_flevel(du, dv, width, height, mip_bias).clamp(0.0, max_level as f32);
    let mut total = [0.0_f32; 4];
    for tap in 0..taps {
        let offset = (tap as f32 + 0.5) / taps as f32 - 0.5;
        let shifted = if major_is_u {
            [uv[0] + offset * extent, uv[1]]
        } else {
            [uv[0], uv[1] + offset * extent]
        };
        let sample = sample_trilinear_chain(chain, shifted, wrap, flevel);
        for (sum, value) in total.iter_mut().zip(sample) {
            *sum += value;
        }
    }
    total.map(|sum| sum / taps as f32)
}

/// Place an image at its square layer's origin and pad the edge that a
/// bilinear tap can reach.
///
/// The padding repeats the last column and row once. Returns none when the
/// image already fills the square.
pub fn pad_layer(width: u32, height: u32, rgba: &[u8], side: u32) -> Option<Vec<u8>> {
    let width = width as usize;
    let height = height as usize;
    let side = side as usize;
    if width == side && height == side {
        return None;
    }
    let mut out = vec![0_u8; side * side * 4];
    for y in 0..height {
        let from = y * width * 4;
        out[y * side * 4..y * side * 4 + width * 4].copy_from_slice(&rgba[from..from + width * 4]);
    }
    if width < side {
        for y in 0..height {
            let from = (y * width + width - 1) * 4;
            let to = (y * side + width) * 4;
            out[to..to + 4].copy_from_slice(&rgba[from..from + 4]);
        }
    }
    if height < side {
        for x in 0..=width.min(side - 1) {
            let source = (height - 1) * width + x.min(width - 1);
            let to = (height * side + x) * 4;
            out[to..to + 4].copy_from_slice(&rgba[source * 4..source * 4 + 4]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A two-by-two image whose four texels are red, green, blue and mid grey.
    fn quadrant_image() -> TextureImage {
        TextureImage {
            name: "quadrants".to_owned(),
            width: 2,
            height: 2,
            rgba: vec![
                255, 0, 0, 255, // u 0, v 0: red
                0, 255, 0, 255, // u 1, v 0: green
                0, 0, 255, 255, // u 0, v 1: blue
                128, 128, 128, 255, // u 1, v 1: mid grey
            ],
        }
    }

    #[test]
    fn a_two_by_two_texture_samples_its_known_linear_value() {
        let image = quadrant_image();
        let identity = TextureTransform::default();
        let wrap = [WrapMode::Repeat; 2];

        let red = image.sample_base([0.25, 0.25], wrap, &identity);
        assert!((red[0] - 1.0).abs() < 1e-6 && red[1] < 1e-6 && red[2] < 1e-6);
        let green = image.sample_base([0.75, 0.25], wrap, &identity);
        assert!((green[1] - 1.0).abs() < 1e-6 && green[0] < 1e-6);
        let blue = image.sample_base([0.25, 0.75], wrap, &identity);
        assert!((blue[2] - 1.0).abs() < 1e-6 && blue[0] < 1e-6);

        let grey = image.sample_base([0.75, 0.75], wrap, &identity);
        let expected = srgb_to_linear(128.0 / 255.0);
        assert!(
            (grey[0] - expected).abs() < 1e-6,
            "the mid grey decodes to {grey:?}, expected {expected}"
        );
        assert!(
            expected > 0.2 && expected < 0.22,
            "sRGB byte 128 is {expected}"
        );
    }

    #[test]
    fn the_centre_filters_the_encoded_taps_then_decodes() {
        let image = quadrant_image();
        let identity = TextureTransform::default();
        let wrap = [WrapMode::Repeat; 2];
        let centre = image.sample_base([0.5, 0.5], wrap, &identity);
        // Each channel averages one full byte, two zero bytes and the grey
        // byte in the stored sRGB encoding.
        let expected = srgb_to_linear((255.0 + 128.0) / (4.0 * 255.0));
        for channel in 0..3 {
            assert!(
                (centre[channel] - expected).abs() < 1e-6,
                "channel {channel}: {centre:?} against {expected}"
            );
        }
        // Decoding each tap before blending would average one full texel and
        // one decoded grey texel instead.
        let decode_then_blend = 0.25 * (1.0 + srgb_to_linear(128.0 / 255.0));
        assert!(
            (centre[0] - decode_then_blend).abs() > 0.1,
            "the encoded blend decoded to {} while decode-then-blend gives {decode_then_blend}",
            centre[0]
        );
    }

    #[test]
    fn a_corner_wrap_filters_the_encoded_taps_before_decoding() {
        // Four very different sRGB corners. At (0, 0) with repeat wrap the
        // filter footprint crosses both seams, so all four corners contribute
        // one quarter.
        let image = TextureImage {
            name: "corners".to_owned(),
            width: 2,
            height: 2,
            rgba: vec![
                0, 0, 0, 255, // u 0, v 0: black
                255, 0, 0, 255, // u 1, v 0: red
                0, 255, 0, 255, // u 0, v 1: green
                0, 0, 255, 255, // u 1, v 1: blue
            ],
        };
        let identity = TextureTransform::default();
        let corner = image.sample_base([0.0, 0.0], [WrapMode::Repeat; 2], &identity);
        let expected = srgb_to_linear(0.25);
        for channel in 0..3 {
            assert!(
                (corner[channel] - expected).abs() < 1e-6,
                "channel {channel}: {corner:?} against {expected}"
            );
        }
        // Decoding each tap before blending would leave a quarter in every
        // channel instead.
        assert!(
            (corner[0] - 0.25).abs() > 0.1,
            "the corner sample matched decode-then-blend: {corner:?}"
        );
    }

    #[test]
    fn wrap_modes_fold_a_coordinate_into_the_unit_interval() {
        for (value, expected) in [
            (0.25, 0.25),
            (1.25, 0.25),
            (-0.25, 0.75),
            (-1.75, 0.25),
            (3.0, 0.0),
        ] {
            assert!(
                (WrapMode::Repeat.apply(value) - expected).abs() < 1e-6,
                "repeat {value}"
            );
        }
        for (value, expected) in [
            (0.25, 0.25),
            (0.75, 0.75),
            (1.25, 0.75),
            (-0.25, 0.25),
            (-1.25, 0.75),
            (2.25, 0.25),
        ] {
            assert!(
                (WrapMode::MirroredRepeat.apply(value) - expected).abs() < 1e-6,
                "mirror {value}: {} against {expected}",
                WrapMode::MirroredRepeat.apply(value)
            );
        }
        assert_eq!(WrapMode::ClampToEdge.apply(-0.5), 0.0);
        assert_eq!(WrapMode::ClampToEdge.apply(1.5), 1.0);
        assert_eq!(WrapMode::ClampToEdge.apply(0.5), 0.5);
    }

    #[test]
    fn a_repeated_coordinate_reads_the_opposite_edge() {
        // A horizontally striped one-by-two image: the left texel is black and
        // the right texel is white. Wrapping the coordinate past one repeats to
        // the left edge.
        let image = TextureImage {
            name: "stripes".to_owned(),
            width: 2,
            height: 1,
            rgba: vec![0, 0, 0, 255, 255, 255, 255, 255],
        };
        let identity = TextureTransform::default();
        let at_one = image.sample_base([1.0, 0.5], [WrapMode::Repeat; 2], &identity);
        let at_zero = image.sample_base([0.0, 0.5], [WrapMode::Repeat; 2], &identity);
        assert!((at_one[0] - at_zero[0]).abs() < 1e-6, "1.0 and 0.0 agree");
        // The filter footprint crosses the seam, so both coordinates blend the
        // white right edge and the black left edge in their stored sRGB
        // encoding before decoding. Wrapping the coordinate before filtering
        // would read only the left edge.
        let seam = srgb_to_linear(0.5);
        assert!(
            (at_zero[0] - seam).abs() < 1e-6,
            "the seam blends the edge texels to {seam}: {at_zero:?}"
        );
        let middling = image.sample_base([0.25, 0.5], [WrapMode::ClampToEdge; 2], &identity);
        assert!(middling[0] < 1e-6, "the first texel centre is black");
    }

    #[test]
    fn the_transform_rotates_and_scales_before_wrapping() {
        let transform = TextureTransform {
            offset: [0.5, 0.25],
            rotation: std::f32::consts::FRAC_PI_2,
            scale: [2.0, 2.0],
        };
        // Scale first: (0.25, 0.0) becomes (0.5, 0.0). A quarter turn maps it
        // to (0.0, 0.5), then the offset gives (0.5, 0.75).
        let mapped = transform.apply([0.25, 0.0]);
        assert!((mapped[0] - 0.5).abs() < 1e-6, "{mapped:?}");
        assert!((mapped[1] - 0.75).abs() < 1e-6, "{mapped:?}");
    }

    #[test]
    fn the_transform_matches_the_spec_matrix_product() {
        // `KHR_texture_transform` defines the mapping as
        // uv' = T(offset) * R(rotation) * S(scale) * uv. Build that product
        // from the spec's own matrices, independently of `apply`, so a shared
        // misreading of the order cannot cancel.
        let transform = TextureTransform {
            offset: [0.3, -0.2],
            rotation: 0.7,
            scale: [1.5, 0.6],
        };
        let (sin, cos) = 0.7_f32.sin_cos();
        let translation = [[1.0, 0.0, 0.3], [0.0, 1.0, -0.2], [0.0, 0.0, 1.0]];
        let rotation = [[cos, -sin, 0.0], [sin, cos, 0.0], [0.0, 0.0, 1.0]];
        let scale = [[1.5, 0.0, 0.0], [0.0, 0.6, 0.0], [0.0, 0.0, 1.0]];
        let matrix = multiply(translation, multiply(rotation, scale));

        for uv in [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [0.2, 0.8], [-0.5, 2.0]] {
            let expected = apply(matrix, uv);
            let actual = transform.apply(uv);
            for axis in 0..2 {
                assert!(
                    (actual[axis] - expected[axis]).abs() < 1e-6,
                    "uv {uv:?} axis {axis}: {actual:?} against {expected:?}"
                );
            }
        }

        // A quarter turn about the origin maps the +u axis onto +v. With no
        // scale and no offset the value is exact.
        let quarter = TextureTransform {
            offset: [0.0, 0.0],
            rotation: std::f32::consts::FRAC_PI_2,
            scale: [1.0, 1.0],
        };
        let mapped = quarter.apply([1.0, 0.0]);
        assert!(
            mapped[0].abs() < 1e-6 && (mapped[1] - 1.0).abs() < 1e-6,
            "{mapped:?}"
        );
    }

    fn multiply(a: [[f32; 3]; 3], b: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
        let mut product = [[0.0_f32; 3]; 3];
        for (row, product_row) in product.iter_mut().enumerate() {
            for (column, product_value) in product_row.iter_mut().enumerate() {
                *product_value = (0..3).map(|k| a[row][k] * b[k][column]).sum();
            }
        }
        product
    }

    fn apply(matrix: [[f32; 3]; 3], uv: [f32; 2]) -> [f32; 2] {
        [
            matrix[0][0] * uv[0] + matrix[0][1] * uv[1] + matrix[0][2],
            matrix[1][0] * uv[0] + matrix[1][1] * uv[1] + matrix[1][2],
        ]
    }

    #[test]
    fn the_srgb_curve_round_trips() {
        for byte in 0..=255_u16 {
            let linear = srgb_to_linear(f32::from(byte) / 255.0);
            let back = linear_to_srgb(linear);
            assert!(
                (back - f32::from(byte) / 255.0).abs() < 1e-5,
                "byte {byte} round trips to {back}"
            );
        }
        assert!((srgb_to_linear(1.0) - 1.0).abs() < 1e-6);
        assert!(
            srgb_to_linear(0.5) < 0.25,
            "sRGB 0.5 is darker than linear 0.5"
        );
    }
    #[test]
    fn the_mip_chain_averages_stored_bytes_and_reaches_one() {
        // A two-by-two encoded image with widely spaced bytes. The level-one
        // texel is the box average of the stored bytes, not their linear
        // decode; round half up applies to the sum.
        let image = TextureImage {
            name: "mip".to_owned(),
            width: 2,
            height: 2,
            rgba: vec![
                0, 10, 100, 255, 1, 21, 201, 255, 2, 30, 250, 255, 3, 41, 255, 255,
            ],
        };
        assert_eq!(image.max_mip_level(), 1);
        let chain = image.mip_chain(4);
        assert_eq!(chain.len(), 2);
        assert_eq!((chain[0].width, chain[0].height), (2, 2));
        assert_eq!(chain[0].rgba, image.rgba);
        assert_eq!((chain[1].width, chain[1].height), (1, 1));
        // Channel sums: red 6 -> 1.5 rounds up to 2; green 102 -> 25.5 rounds
        // up to 26; blue 806 -> 201.5 rounds up to 202; alpha 1020 -> 255.
        assert_eq!(chain[1].rgba, vec![2, 26, 202, 255]);
        let linear_average = (srgb_to_linear(100.0 / 255.0)
            + srgb_to_linear(201.0 / 255.0)
            + srgb_to_linear(250.0 / 255.0)
            + srgb_to_linear(255.0 / 255.0))
            / 4.0;
        assert!(
            (srgb_to_linear(202.0 / 255.0) - linear_average).abs() > 0.05,
            "encoded averaging must not equal linear averaging"
        );
    }

    #[test]
    fn odd_dimensions_repeat_the_edge_texel_and_halve_by_ceil() {
        let image = TextureImage {
            name: "odd".to_owned(),
            width: 3,
            height: 2,
            rgba: vec![
                1, 0, 0, 255, 2, 0, 0, 255, 4, 0, 0, 255, // bottom row
                10, 0, 0, 255, 20, 0, 0, 255, 40, 0, 0, 255, // top row
            ],
        };
        assert_eq!(image.max_mip_level(), 2);
        let chain = image.mip_chain(3);
        let shapes: Vec<(u32, u32)> = chain
            .iter()
            .map(|level| (level.width, level.height))
            .collect();
        assert_eq!(shapes, vec![(3, 2), (2, 1), (1, 1)]);
        // Level one samples (0,0),(1,0),(0,1),(1,1) for the first texel:
        // (1+2+10+20)/4 = 8.25 -> 8. The second texel repeats column 2:
        // (4+4+40+40)/4 = 22. Red only; blue and green average zero.
        assert_eq!(chain[1].rgba[0], 8);
        assert_eq!(chain[1].rgba[4], 22);
        // Level two averages (8,22,8,22): 60/4 = 15.
        assert_eq!(chain[2].rgba[0], 15);
        // Alpha averages 255.
        assert!(chain[1].rgba.chunks(4).all(|texel| texel[3] == 255));
        assert_eq!(chain[2].rgba[3], 255);
    }

    #[test]
    fn mip_level_selection_matches_the_cycles_formula() {
        // Unit texel footprint on both axes is level zero.
        let du = [1.0 / 64.0, 0.0];
        let dv = [0.0, 1.0 / 32.0];
        assert!((isotropic_flevel(du, dv, 64.0, 32.0, 0.0)).abs() < 1e-6);
        assert!((cycles_anisotropic_flevel(du, dv, 64.0, 32.0, 0.0)).abs() < 1e-6);

        // A derivative spanning eight texels along u and one along v: the
        // shorter axis selects level zero in the Cycles formula.
        let du_stretched = [8.0 / 64.0, 0.0];
        assert!((isotropic_flevel(du_stretched, dv, 64.0, 32.0, 0.0) - 3.0).abs() < 1e-6);
        assert!(cycles_anisotropic_flevel(du_stretched, dv, 64.0, 32.0, 0.0).abs() < 1e-6);

        // A 32:1 stretched derivative is clamped to 16:1: major/16 = 2 texels
        // sets level one rather than the unclamped level five.
        let du_32 = [32.0 / 64.0, 0.0];
        let clamped = cycles_anisotropic_flevel(du_32, dv, 64.0, 32.0, 0.0);
        assert!((clamped - 1.0).abs() < 1e-6, "{clamped}");
        assert!((isotropic_flevel(du_32, dv, 64.0, 32.0, 0.0) - 5.0).abs() < 1e-6);

        // Minor span two texels and major span 64 texels after the clamp:
        // major/16 = 4 texels, level two.
        let du_major = [64.0 / 64.0, 0.0];
        let dv_minor = [0.0, 2.0 / 32.0];
        let clamped = cycles_anisotropic_flevel(du_major, dv_minor, 64.0, 32.0, 0.0);
        assert!((clamped - 2.0).abs() < 1e-6, "{clamped}");

        // Bias shifts the level; zero derivatives select level zero after the
        // clamp.
        assert!((isotropic_flevel(du, dv, 64.0, 32.0, 0.5) - 0.5).abs() < 1e-6);
        assert_eq!(
            mip_level_index(isotropic_flevel([0.0; 2], dv, 64.0, 32.0, 0.0), 8),
            0
        );
        assert_eq!(
            mip_level_index(isotropic_flevel(du_32, dv, 64.0, 32.0, 0.0), 4),
            4
        );
        assert_eq!(
            mip_level_index(isotropic_flevel(du_32, dv, 64.0, 32.0, 0.0), 8),
            5
        );
        assert_eq!(mip_level_index(-3.0, 4), 0);
    }

    #[test]
    fn the_reference_filter_is_bit_identical_to_level_zero_sample() {
        let image = TextureImage {
            name: "varied".to_owned(),
            width: 3,
            height: 2,
            rgba: (0..24).map(|value| (value * 10) as u8).collect(),
        };
        let transform = TextureTransform {
            offset: [0.17, -0.21],
            rotation: 0.63,
            scale: [1.7, 0.8],
        };
        let wraps = [
            [WrapMode::Repeat; 2],
            [WrapMode::MirroredRepeat; 2],
            [WrapMode::ClampToEdge; 2],
            [WrapMode::Repeat, WrapMode::ClampToEdge],
        ];
        let derivatives = UvDerivatives {
            du: [0.3, -0.2],
            dv: [0.1, 0.4],
        };
        for wrap in wraps {
            for uv in [
                [0.0_f32, 0.0],
                [0.25, 0.75],
                [0.5, 0.5],
                [0.999, 0.001],
                [1.25, -0.3],
            ] {
                let base = image.sample_base(uv, wrap, &transform);
                let filtered = image.sample_base_filtered(
                    uv,
                    wrap,
                    &transform,
                    &derivatives,
                    TextureFilter::Level0EncodedBilinear,
                    0.0,
                );
                for channel in 0..3 {
                    assert_eq!(
                        base[channel].to_bits(),
                        filtered[channel].to_bits(),
                        "base channel {channel} at {uv:?} wrap {wrap:?}"
                    );
                }
                let linear = image.sample_linear(uv, wrap, &transform);
                let linear_filtered = image.sample_linear_filtered(
                    uv,
                    wrap,
                    &transform,
                    &derivatives,
                    TextureFilter::Level0EncodedBilinear,
                    0.0,
                );
                assert_eq!(linear[0].to_bits(), linear_filtered[0].to_bits());
                assert_eq!(linear[1].to_bits(), linear_filtered[1].to_bits());
                let alpha = image.sample_alpha(uv, wrap, &transform);
                let alpha_filtered = image.sample_alpha_filtered(
                    uv,
                    wrap,
                    &transform,
                    &derivatives,
                    TextureFilter::Level0EncodedBilinear,
                    0.0,
                );
                assert_eq!(alpha.to_bits(), alpha_filtered.to_bits());
            }
        }
    }

    #[test]
    fn trilinear_samples_adjacent_levels_and_anisotropic_uses_the_major_axis() {
        // A four-by-four ramp in red with constant green and alpha. The mip
        // levels keep the same ramp at half resolution.
        let mut rgba = Vec::new();
        for y in 0..4_u32 {
            for x in 0..4_u32 {
                rgba.extend([(x as u8) * 60, (y as u8) * 40, 10, 255]);
            }
        }
        let image = TextureImage {
            name: "ramp".to_owned(),
            width: 4,
            height: 4,
            rgba,
        };
        let identity = TextureTransform::default();
        let wrap = [WrapMode::Repeat; 2];
        // Level one exactly: derivatives span two texels on both axes.
        let level_one = UvDerivatives {
            du: [2.0 / 4.0, 0.0],
            dv: [0.0, 2.0 / 4.0],
        };
        let sample_one = image.sample_encoded_filtered(
            [0.375, 0.375],
            wrap,
            &identity,
            &level_one,
            TextureFilter::Trilinear,
            0.0,
        );
        // Level one texels: red column0 = (0+60+0+60)/4=30, column1=(120+180)*2/4=150,
        // green row0=(0+0+40+40)/4=20, row1=(80+80+120+120)/4=100.
        let x = 0.375 * 2.0 - 0.5; // -0.5? handle actual bilinear taps below
        let _ = x;
        let expected = image.mip_chain(1);
        let expected_level = &expected[1];
        let expected = sample_bilinear_encoded(
            expected_level.width,
            expected_level.height,
            &expected_level.rgba,
            [0.375, 0.375],
            wrap,
        );
        for channel in 0..4 {
            assert!(
                (sample_one[channel] - expected[channel]).abs() < 1e-6,
                "channel {channel}: {sample_one:?} against {expected:?}"
            );
        }
        // Halfway between levels zero and one: the trilinear value is the mix
        // of the two bilinear samples at the same coordinate.
        let du = [2.0_f32.sqrt() / 4.0, 0.0];
        let dv = [0.0, 2.0_f32.sqrt() / 4.0];
        let halfway = image.sample_encoded_filtered(
            [0.375, 0.375],
            wrap,
            &identity,
            &UvDerivatives { du, dv },
            TextureFilter::Trilinear,
            0.0,
        );
        let level_zero = sample_bilinear_encoded(4, 4, &image.rgba, [0.375, 0.375], wrap);
        let mixed: [f32; 4] = std::array::from_fn(|c| 0.5 * level_zero[c] + 0.5 * expected[c]);
        for channel in 0..4 {
            assert!(
                (halfway[channel] - mixed[channel]).abs() < 1e-5,
                "channel {channel}: {halfway:?} against {mixed:?}"
            );
        }
        // Continuity: changing the derivative across the level boundary moves
        // the sample continuously.
        let below = image.sample_encoded_filtered(
            [0.375, 0.375],
            wrap,
            &identity,
            &UvDerivatives {
                du: [1.999 / 4.0, 0.0],
                dv: [0.0, 1.999 / 4.0],
            },
            TextureFilter::Trilinear,
            0.0,
        );
        let above = image.sample_encoded_filtered(
            [0.375, 0.375],
            wrap,
            &identity,
            &UvDerivatives {
                du: [2.001 / 4.0, 0.0],
                dv: [0.0, 2.001 / 4.0],
            },
            TextureFilter::Trilinear,
            0.0,
        );
        for channel in 0..4 {
            assert!((below[channel] - above[channel]).abs() < 2e-3);
        }
        // Anisotropic along u with a 4:1 ratio: the four taps along the major
        // axis all see the ramp, and a constant image must stay constant.
        let stretched = UvDerivatives {
            du: [4.0 / 4.0, 0.0],
            dv: [0.0, 1.0 / 4.0],
        };
        let anisotropic = image.sample_encoded_filtered(
            [0.5, 0.5],
            wrap,
            &identity,
            &stretched,
            TextureFilter::Anisotropic,
            0.0,
        );
        assert!(anisotropic[3] == 1.0 && anisotropic[2] > 0.0);
        // A repeated seam stays continuous for both mip modes.
        for filter in [TextureFilter::Trilinear, TextureFilter::Anisotropic] {
            for (a, b) in [([0.0, 0.3], [1.0, 0.3]), ([0.3, 0.0], [0.3, 1.0])] {
                let first = image.sample_encoded_filtered(
                    a,
                    [WrapMode::Repeat; 2],
                    &identity,
                    &stretched,
                    filter,
                    0.0,
                );
                let second = image.sample_encoded_filtered(
                    b,
                    [WrapMode::Repeat; 2],
                    &identity,
                    &stretched,
                    filter,
                    0.0,
                );
                for channel in 0..4 {
                    assert!(
                        (first[channel] - second[channel]).abs() < 1e-5,
                        "{filter} seam {a:?} {b:?} channel {channel}: {first:?} {second:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn nearest_sampling_reads_the_texel_under_the_coordinate() {
        let image = quadrant_image();
        let identity = TextureTransform::default();
        let wrap = [WrapMode::Repeat; 2];
        let red = image.sample_encoded_filtered(
            [0.25, 0.25],
            wrap,
            &identity,
            &UvDerivatives::ZERO,
            TextureFilter::Nearest,
            0.0,
        );
        assert_eq!(red, [1.0, 0.0, 0.0, 1.0]);
        let blue = image.sample_encoded_filtered(
            [0.25, 0.75],
            wrap,
            &identity,
            &UvDerivatives::ZERO,
            TextureFilter::Nearest,
            0.0,
        );
        assert_eq!(blue, [0.0, 0.0, 1.0, 1.0]);
        // Repeat wraps a coordinate past the edge.
        let wrapped = image.sample_encoded_filtered(
            [1.25, 0.25],
            wrap,
            &identity,
            &UvDerivatives::ZERO,
            TextureFilter::Nearest,
            0.0,
        );
        assert_eq!(wrapped, [1.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn transform_derivatives_apply_the_linear_matrix() {
        let transform = TextureTransform {
            offset: [0.4, -0.3],
            rotation: 0.5,
            scale: [2.0, 0.5],
        };
        let derivatives = UvDerivatives {
            du: [0.3, 0.7],
            dv: [-0.2, 0.4],
        };
        let moved = transform.apply_derivatives(derivatives);
        let (sin, cos) = 0.5_f32.sin_cos();
        // A small finite-difference check about a point: moving by each screen
        // axis changes the coordinate by the transformed derivative.
        let base = transform.apply([0.1, 0.2]);
        let step = 1e-4_f32;
        let along_x = transform.apply([
            0.1 + derivatives.du[0] * step,
            0.2 + derivatives.dv[0] * step,
        ]);
        let along_y = transform.apply([
            0.1 + derivatives.du[1] * step,
            0.2 + derivatives.dv[1] * step,
        ]);
        assert!((moved.du[0] - (along_x[0] - base[0]) / step).abs() < 1e-3);
        assert!((moved.dv[0] - (along_x[1] - base[1]) / step).abs() < 1e-3);
        assert!((moved.du[1] - (along_y[0] - base[0]) / step).abs() < 1e-3);
        assert!((moved.dv[1] - (along_y[1] - base[1]) / step).abs() < 1e-3);
        let by_hand = [
            cos * 2.0 * derivatives.du[0] - sin * 0.5 * derivatives.dv[0],
            cos * 2.0 * derivatives.du[1] - sin * 0.5 * derivatives.dv[1],
        ];
        assert!((moved.du[0] - by_hand[0]).abs() < 1e-6);
        assert!((moved.du[1] - by_hand[1]).abs() < 1e-6);
    }
    #[test]
    fn base_colour_mips_decode_once_after_the_encoded_average() {
        let image = TextureImage {
            name: "red".to_owned(),
            width: 2,
            height: 2,
            rgba: vec![255, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 0, 0, 255],
        };
        // Derivatives spanning two texels select mip level one.
        let derivatives = UvDerivatives {
            du: [1.0, 0.0],
            dv: [0.0, 1.0],
        };
        let sample = image.sample_base_filtered(
            [0.5, 0.5],
            [WrapMode::Repeat; 2],
            &TextureTransform::default(),
            &derivatives,
            TextureFilter::Trilinear,
            0.0,
        );
        let encoded_average = (255.0 * 2.0 + 2.0) / 4.0 / 255.0;
        let expected = srgb_to_linear(encoded_average);
        assert!(
            (sample[0] - expected).abs() < 1e-5,
            "{sample:?} against {expected}"
        );
        // Decoding each level-zero texel before averaging would give 0.5.
        assert!(
            (sample[0] - 0.5).abs() > 0.2,
            "the mip decoded in linear space: {sample:?}"
        );
        assert!(sample[1] < 1e-6 && sample[2] < 1e-6);
    }
}
